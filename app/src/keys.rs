//! The user's keys: who can use which, bringing more in, and the vault.

use crate::{App, Result, words};
use chameleon_core::profile::Home;
use chameleon_core::userkeys::{self, Found, New, Place, State as Vault, UserKey};
use chameleon_daemon::install::{self, Progress};
use serde::Serialize;
use std::io;
use std::path::PathBuf;
use tauri::{State, ipc::Channel};
use tokio::sync::mpsc;

/// The keyring can wait for the user to unlock it, and the vault for a website.
async fn work<T: Send + 'static>(
    app: &App,
    work: impl FnOnce(&Home) -> io::Result<T> + Send + 'static,
) -> Result<T> {
    let home = app.home.clone();
    let done = tauri::async_runtime::spawn_blocking(move || work(&home));
    done.await.map_err(words)?.map_err(words)
}

#[derive(Serialize)]
pub struct Keys {
    vault: Vault,
    keys: Vec<UserKey>,
    /// The keys are there but can't be listed.
    problem: Option<String>,
}

#[tauri::command]
pub async fn keys(app: State<'_, App>) -> Result<Keys> {
    work(&app, |home| {
        let (keys, problem) = match userkeys::all(home) {
            Ok(keys) => (keys, None),
            Err(error) => (vec![], Some(error.to_string())),
        };
        Ok(Keys { vault: userkeys::vault(), keys, problem })
    })
    .await
}

#[tauri::command]
pub async fn add_key(app: State<'_, App>, new: New, value: String) -> Result<()> {
    work(&app, move |home| userkeys::add(home, new, &value)).await
}

#[tauri::command]
pub async fn remove_key(app: State<'_, App>, name: String) -> Result<()> {
    work(&app, move |home| userkeys::remove(home, &name)).await
}

#[tauri::command]
pub async fn give_key(app: State<'_, App>, name: String, agents: Vec<String>) -> Result<()> {
    work(&app, move |home| userkeys::give(home, &name, agents)).await
}

/// Where a key with this name probably goes.
#[tauri::command]
pub fn known_site(name: &str) -> Option<(&'static str, Place)> {
    userkeys::known(name)
}

/// The names in a `.env` file. The page never gets the keys.
#[tauri::command]
pub async fn keys_in(app: State<'_, App>, file: PathBuf) -> Result<Vec<Found>> {
    work(&app, move |home| userkeys::look(home, &file)).await
}

#[tauri::command]
pub async fn bring_keys(app: State<'_, App>, file: PathBuf, picked: Vec<New>) -> Result<()> {
    work(&app, move |home| userkeys::bring(home, &file, picked)).await
}

/// Moves what's in the keyring to the vault. Returns what has to stay.
#[tauri::command]
pub async fn move_keys(app: State<'_, App>) -> Result<Vec<String>> {
    work(&app, userkeys::move_to_vault).await
}

/// Installs the vault, or removes it with every key in it.
#[tauri::command]
pub async fn change_vault(install: bool, progress: Channel<Progress>) -> Result<()> {
    let (tell, mut told) = mpsc::unbounded_channel();
    let work = tokio::spawn(install::vault(install, tell));
    while let Some(said) = told.recv().await {
        let _ = progress.send(said);
    }
    work.await.map_err(words)?.map_err(words)
}
