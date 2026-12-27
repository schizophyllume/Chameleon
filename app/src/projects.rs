//! The window's side of projects.

use crate::{App, Result, words};
use chameleon_core::config::Config;
use chameleon_core::profile::Home;
use chameleon_core::projects::{How, Project, Session};
use chameleon_daemon::ask;
use chameleon_daemon::wire::{Open, WorkStatus};
use serde::Serialize;
use std::io;
use std::path::PathBuf;
use tauri::State;

#[derive(Serialize)]
pub struct Card {
    #[serde(flatten)]
    project: Project,
    /// Whether its folder can't be found.
    missing: bool,
    sessions: Vec<SessionCard>,
}

#[derive(Serialize)]
struct SessionCard {
    #[serde(flatten)]
    session: Session,
    /// None if nobody's opened it since Chameleon started.
    status: Option<WorkStatus>,
}

/// None if the user hasn't turned projects on.
pub fn overview(home: &Home, mut work: Vec<WorkStatus>) -> Option<Result<Vec<Card>>> {
    let mut card = |project: Project| {
        let mut status = |id: &str| {
            let is = |one: &WorkStatus| one.project == project.id && one.session == id;
            work.iter().position(is).map(|at| work.swap_remove(at))
        };
        let sessions = home.sessions(&project.id)?.into_iter();
        let sessions = sessions.map(|session| SessionCard { status: status(&session.id), session });
        io::Result::Ok(Card {
            sessions: sessions.collect(),
            missing: !project.folder.is_dir(),
            project,
        })
    };
    match Config::load(home) {
        Ok(config) if !config.projects => None,
        Ok(_) => {
            let projects = home.projects().and_then(|all| all.into_iter().map(&mut card).collect());
            Some(projects.map_err(words))
        }
        Err(error) => Some(Err(words(error))),
    }
}

#[tauri::command]
pub async fn use_projects(app: State<'_, App>, on: bool) -> Result<()> {
    let mut config = Config::load(&app.home).map_err(words)?;
    config.projects = on;
    config.save(&app.home).map_err(words)?;
    if on || chameleon_daemon::status(&app.home).await.map_err(words)?.is_none() {
        return Ok(());
    }
    ask(&app.home, &Open::RestWork).await.map_err(words)?
}

/// Returns the project's ID.
#[tauri::command]
pub async fn add_project(app: State<'_, App>, folder: PathBuf) -> Result<String> {
    app.home.add_project(&folder).map_err(words)
}

/// Returns the session's ID. Nothing runs until something's said in it.
#[tauri::command]
pub async fn start_session(
    app: State<'_, App>,
    project: &str,
    how: How,
    said: &str,
) -> Result<String> {
    app.home.start_session(project, how, said).map_err(words)
}

/// How new sessions there start, whoever starts them.
#[tauri::command]
pub async fn change_project(app: State<'_, App>, project: &str, how: How) -> Result<()> {
    let project = app.home.project(project).map_err(words)?;
    app.home.save_project(&Project { how, ..project }).map_err(words)
}

/// Counts from the next message.
#[tauri::command]
pub async fn change_session(
    app: State<'_, App>,
    project: &str,
    session: &str,
    how: How,
) -> Result<()> {
    let mut now = app.home.session(project, session).map_err(words)?;
    now.how = how;
    app.home.save_session(project, &now).map_err(words)
}

/// Deletes a session, or a whole project without one. The page asks first.
#[tauri::command]
pub async fn drop_work(
    app: State<'_, App>,
    project: String,
    session: Option<String>,
) -> Result<()> {
    ask(&app.home, &Open::DropWork { project, session }).await.map_err(words)?
}
