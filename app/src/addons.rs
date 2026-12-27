//! Add-ons and skills: what there is, adding more, and filling in what they need.

use crate::{App, Result, words};
use chameleon_core::addons::{Added, Addon, Happening, official};
use chameleon_core::answers::{Answer, Answers, Asked, Kind};
use chameleon_core::skills::Skill;
use chameleon_daemon::addons::{self, Reason, Whose};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{State, ipc::Channel};
use tokio::sync::mpsc;

/// What a form in the window has going on. A form has an ID of its own, because someone who's
/// still being made doesn't.
#[derive(Default)]
pub struct Forms {
    /// New logins, by form, add-on and setting, until they're saved. The page never gets them.
    signed_in: Mutex<HashMap<(String, String, String), String>>,
    /// The latest check, and its number.
    checking: Mutex<Option<(u64, tokio::task::AbortHandle)>>,
}

impl Forms {
    /// Everything answered: what's saved, what the page has, and any new logins.
    pub fn answers(&self, form: &str, addon: &Addon, old: &Answers, mut new: Answers) -> Answers {
        let sign_ins = addon.about.settings.iter().filter(|asked| asked.kind == Kind::SignIn);
        // The page only knows that there is one.
        sign_ins.clone().for_each(|asked| drop(new.remove(&asked.id)));
        let mut all = addon.merge(old, new);
        let signed_in = self.signed_in.lock().unwrap();
        for asked in sign_ins {
            let key = (form.to_owned(), addon.id.clone(), asked.id.clone());
            if let Some(login) = signed_in.get(&key) {
                all.insert(asked.id.clone(), Answer::One(login.clone()));
            }
        }
        all
    }

    pub fn close(&self, form: &str) {
        self.signed_in.lock().unwrap().retain(|(one, ..), _| one != form);
    }
}

#[derive(Serialize)]
pub struct Extras {
    addons: Vec<Extra>,
    skills: Vec<Skill>,
}

#[derive(Default, Serialize)]
struct Extra {
    id: String,
    name: String,
    about: String,
    /// Whether it comes with Chameleon.
    official: bool,
    events: Vec<Happening>,
    settings: Vec<Asked>,
    commands: Vec<String>,
    problem: Option<String>,
}

/// Every add-on and skill there is, on or not.
#[tauri::command]
pub async fn extras(app: State<'_, App>) -> Result<Extras> {
    let addons = app.home.addons().map_err(words)?.into_iter().map(|(id, addon)| match addon {
        Ok(addon) => Extra {
            commands: addon.commands().into_iter().map(String::from).collect(),
            // The user's own with the same ID isn't.
            official: official(&id) && !addon.folder.starts_with(app.home.addons_folder()),
            id,
            name: addon.about.name,
            about: addon.about.about,
            events: addon.about.events,
            settings: addon.about.settings,
            problem: None,
        },
        Err(error) => {
            Extra { name: id.clone(), id, problem: Some(error.to_string()), ..Extra::default() }
        }
    });
    Ok(Extras { addons: addons.collect(), skills: app.home.skills().map_err(words)? })
}

#[tauri::command]
pub async fn add_extra(app: State<'_, App>, folder: PathBuf) -> Result<Vec<Added>> {
    app.home.add(&folder).map_err(words)
}

/// Runs an add-on's setup with what's in the form, or signs in. A later one ends it. They can
/// arrive in any order, so `number` says which is later.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn check_addon(
    app: State<'_, App>,
    form: String,
    number: u64,
    agent: Option<String>,
    addon: &str,
    answers: Answers,
    sign_in: Option<String>,
    told: Channel<Value>,
) -> Result<()> {
    let addon = app.home.addon(addon).map_err(words)?;
    let whose = whose(&app, &form, agent, &addon, answers)?;
    let (tell, mut said) = mpsc::unbounded_channel::<Value>();
    let running = addon.clone();
    let work = tokio::spawn(async move {
        let reason = sign_in.as_deref().map_or(Reason::Check, Reason::SignIn);
        addons::set_up(&whose, &running, reason, tell).await
    });
    {
        let mut checking = app.forms.checking.lock().unwrap();
        if checking.as_ref().is_some_and(|(latest, _)| *latest > number) {
            work.abort();
        } else if let Some((_, last)) = checking.replace((number, work.abort_handle())) {
            last.abort();
        }
    }
    while let Some(said) = said.recv().await {
        let Some(new) = said["answer"].as_object() else {
            let _ = told.send(said);
            continue;
        };
        for (setting, login) in new {
            let key = (form.clone(), addon.id.clone(), setting.clone());
            let login = login.as_str().unwrap_or_default().to_owned();
            app.forms.signed_in.lock().unwrap().insert(key, login);
            let _ = told.send(json!({"signed_in": setting}));
        }
    }
    work.await.map_err(words)?.map_err(words)
}

/// Has an add-on's setup look for people by name. Returns everything it says.
#[tauri::command]
pub async fn search_addon(
    app: State<'_, App>,
    form: String,
    agent: Option<String>,
    addon: &str,
    answers: Answers,
    name: String,
) -> Result<Vec<Value>> {
    let addon = app.home.addon(addon).map_err(words)?;
    let whose = whose(&app, &form, agent, &addon, answers)?;
    let (tell, mut said) = mpsc::unbounded_channel();
    addons::set_up(&whose, &addon, Reason::Search(&name), tell).await.map_err(words)?;
    Ok(std::iter::from_fn(|| said.try_recv().ok()).collect())
}

/// Who setup runs for, with what's in the form.
fn whose(
    app: &App,
    form: &str,
    agent: Option<String>,
    addon: &Addon,
    answers: Answers,
) -> Result<Whose> {
    let profile = agent.map(|agent| app.home.open(&agent)).transpose().map_err(words)?;
    let old = profile.as_ref().map(|profile| profile.answers(&addon.id)).unwrap_or_default();
    let whose = match &profile {
        Some(profile) => Whose::new(&app.home, profile, addon),
        None => Whose::nobody(&app.home),
    };
    Ok(whose.with(app.forms.answers(form, addon, &old, answers)))
}

/// Saves what's in the form.
#[tauri::command]
pub async fn answer_addon(
    app: State<'_, App>,
    form: String,
    agent: String,
    addon: String,
    answers: Answers,
) -> Result<()> {
    let addon = app.home.addon(&addon).map_err(words)?;
    let mut profile = app.home.open(&agent).map_err(words)?;
    let answers = app.forms.answers(&form, &addon, &profile.answers(&addon.id), answers);
    // The keyring can wait for the user to unlock it.
    let saved = tauri::async_runtime::spawn_blocking(move || profile.answer(&addon, answers));
    saved.await.map_err(words)?.map_err(words)?;
    app.forms.close(&form);
    Ok(())
}

/// Opens a page in the user's browser.
/// Shows an agent's own folder in the file manager.
#[tauri::command]
pub async fn open_folder(app: State<'_, App>, agent: String) -> Result<()> {
    let own = app.home.open(&agent).map_err(words)?.own_folder();
    open::that_detached(own).map_err(words)
}

#[tauri::command]
pub async fn open_link(url: String) -> Result<()> {
    let test = cfg!(debug_assertions) && url.starts_with("http://127.0.0.1:");
    if !url.starts_with("https://") && !test {
        return Err("that isn't a link to a website".into());
    }
    open::that_detached(url).map_err(words)
}
