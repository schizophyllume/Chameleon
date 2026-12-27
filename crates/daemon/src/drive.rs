//! Sessions in projects that an agent started or steers. The agent hears back when one finishes,
//! and the user is asked its questions wherever they asked the agent for it.

use crate::agent::{Agent, Answer, Command, Turn, Why};
use crate::wire::{Do, State, Update};
use crate::work::Worker;
use chameleon_core::config::Config;
use chameleon_core::files;
use chameleon_core::wake::{Event, Rule, Woken};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::{fs, io};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::AbortHandle;

const FILE: &str = "driving.json";

/// Where an add-on can pass something on to, such as a Discord channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub addon: String,
    pub to: Value,
}

impl Place {
    /// Where the reply to a message goes. None if that's the window.
    pub fn of(why: &Why) -> Option<Place> {
        let Why::Happened(woken) = why else { return None };
        Some(Place { addon: woken.addon.clone(), to: woken.reply_to.clone()? })
    }
}

/// The sessions one agent waits for.
#[derive(Default)]
pub struct Driving {
    /// Saved, so a restart can't leave them waiting for ever.
    waiting: Vec<Drive>,
    /// Sessions that something is listening to.
    followed: Vec<(String, String)>,
    last: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Drive {
    project: String,
    session: String,
    /// Where they were last asked for something here.
    place: Option<Place>,
    /// Their messages that it hasn't finished with.
    turns: VecDeque<String>,
    /// Whether they stopped it themselves, so they needn't hear of it.
    #[serde(skip)]
    stopped: bool,
}

impl Driving {
    fn load(run: &Path) -> io::Result<Vec<Drive>> {
        Ok(serde_json::from_str(&files::read(&run.join(FILE))?).unwrap_or_default())
    }

    fn save(&self, run: &Path) -> io::Result<()> {
        fs::create_dir_all(run)?;
        let waiting = self.waiting.iter().filter(|drive| !drive.turns.is_empty());
        let waiting: Vec<_> = waiting.collect();
        files::write(&run.join(FILE), &serde_json::to_string(&waiting)?)
    }

    fn find(&mut self, project: &str, session: &str) -> Option<&mut Drive> {
        self.waiting.iter_mut().find(|one| one.project == project && one.session == session)
    }
}

/// Says something in a session, and has the agent told how it went.
pub fn say(agent: &Arc<Agent>, project: &str, session: &str, text: &str) -> io::Result<()> {
    let worker = agent.workers.get(project, session)?;
    let name = agent.profile()?.settings.name;
    let Config { you, words, .. } = Config::load(&agent.home)?;
    let user = you.name.unwrap_or_else(|| words.tell("the user"));
    let what = words.tell("an AI agent");
    let text = format!(
        "[This is from {name}, {what} working for {user}. Your last message goes back to \
         {name}.]\n\n{text}"
    );
    let mut driving = agent.driving.lock().unwrap();
    driving.last += 1;
    let turn = format!("{} {} {}", agent.id, crate::now(), driving.last);
    let place = agent.place.lock().unwrap().clone();
    match driving.find(project, session) {
        Some(drive) => {
            drive.place = place;
            drive.turns.push_back(turn.clone());
        }
        None => driving.waiting.push(Drive {
            project: project.into(),
            session: session.into(),
            place,
            turns: [turn.clone()].into(),
            stopped: false,
        }),
    }
    driving.save(&agent.run_folder())?;
    let key = (project.to_owned(), session.to_owned());
    if !driving.followed.contains(&key) {
        driving.followed.push(key.clone());
        // Before anything's said, so nothing is missed.
        let (updates, _) = worker.follow();
        tokio::spawn(follow(agent.clone(), worker.clone(), key, updates));
    }
    drop(driving);
    worker.say(turn, text);
    Ok(())
}

/// Stops what a session is doing. False if that was nothing.
pub fn stop(agent: &Agent, project: &str, session: &str) -> io::Result<bool> {
    let worker = agent.workers.get(project, session)?;
    if worker.status().state != State::Replying {
        return Ok(false);
    }
    if let Some(drive) = agent.driving.lock().unwrap().find(project, session) {
        drive.stopped = true;
    }
    worker.take(Do::Interrupt);
    Ok(true)
}

/// Called once the agent has the news, so Chameleon stopping in between loses none.
pub fn save(agent: &Agent) {
    if let Err(error) = agent.driving.lock().unwrap().save(&agent.run_folder()) {
        agent.note(format!("couldn't save which sessions they wait for: {error}"));
    }
}

/// What they were waiting for when Chameleon last stopped.
pub fn lost(agent: &Agent) -> io::Result<Vec<Turn>> {
    let run = agent.run_folder();
    let lost = Driving::load(&run)?;
    if lost.is_empty() {
        return Ok(vec![]);
    }
    Driving::default().save(&run)?;
    let news = "Chameleon stopped while it was working on this, so it isn't finished. Its chat is \
                kept, and `message_session` carries on with it.";
    let turn = |drive: &Drive| {
        turn(agent, &drive.project, &drive.session, drive.place.clone(), "was cut off", news)
    };
    Ok(lost.iter().map(turn).collect())
}

/// News about a session, as a message to the agent. Their reply goes to `place`.
fn turn(
    agent: &Agent,
    project: &str,
    session: &str,
    place: Option<Place>,
    how: &str,
    said: &str,
) -> Turn {
    let title = agent.home.session(project, session).map(|session| session.title);
    let title = title.map(|title| format!(" \"{title}\"")).unwrap_or_default();
    let back = if place.is_some() { " Your reply goes back to where you started it." } else { "" };
    let text = format!(
        "[The session{title} {how}. Project: {project}. Session: {session}.{back}]\n\n{said}"
    );
    let why = match place {
        None => Why::Project,
        Some(Place { addon, to }) => {
            let event = Event { on: "project".into(), ..Event::default() };
            let (rule, reply_to) = (Rule::new("project"), Some(to));
            Why::Happened(Box::new(Woken { rule, addon, reply_to, events: vec![event] }))
        }
    };
    Turn { id: None, text, files: vec![], why }
}

/// Listens to a session until it's gone.
async fn follow(
    agent: Arc<Agent>,
    worker: Arc<Worker>,
    key: (String, String),
    mut updates: broadcast::Receiver<Update>,
) {
    let (project, session) = &key;
    let name = agent.home.project(project).map_or(project.clone(), |project| project.name);
    let drive = |change: &mut dyn FnMut(&mut Drive)| {
        agent.driving.lock().unwrap().find(project, session).map(change);
    };
    // Whether it's working for the agent. What it goes on with by itself is for the same one.
    let mut theirs = false;
    // What it said since it last used a tool.
    let mut said = String::new();
    let mut used_tool = false;
    // Its questions that the user has, with the agent's number for each.
    let mut asked: BTreeMap<u64, (u64, AbortHandle)> = BTreeMap::new();
    let take_back = |asked: &mut BTreeMap<u64, (u64, AbortHandle)>| {
        std::mem::take(asked).into_values().for_each(|(_, task)| task.abort());
    };
    loop {
        let update = tokio::select! {
            // In order, so how it ended comes before that it's gone.
            biased;
            update = updates.recv() => update,
            () = worker.finished() => break,
        };
        match update {
            Ok(Update::Started { id, .. }) => {
                if let Some(id) = &id {
                    theirs = false;
                    drive(&mut |drive| theirs = drive.turns.contains(id));
                }
                (said, used_tool) = (String::new(), false);
            }
            Ok(Update::Tool { .. }) => used_tool = true,
            Ok(Update::Text { text }) if used_tool && text.trim().is_empty() => {}
            Ok(Update::Text { text }) => {
                if std::mem::take(&mut used_tool) {
                    said.clear();
                }
                said.push_str(&text);
            }
            Ok(Update::Ask { ask, what, all, .. }) if theirs => {
                let mut place = None;
                drive(&mut |drive| place = drive.place.clone());
                let what = format!("let a session in {name} {what}");
                let all = all.map(|all| format!("{all} in this session"));
                let (ours, waiting) = agent.ask_for_session(what, all, place);
                let worker = worker.clone();
                let task = tokio::spawn(async move {
                    if let Some(Answer { allow, all }) = waiting.answer().await {
                        worker.take(Do::Answer { ask, allow, all });
                    }
                });
                asked.insert(ask, (ours, task.abort_handle()));
            }
            Ok(Update::Answered { ask, allowed }) => {
                let Some((ours, task)) = asked.remove(&ask) else { continue };
                match allowed {
                    // In the Projects tab, if it wasn't through the agent.
                    Some(allowed) => drop(agent.answer(ours, allowed)),
                    None => task.abort(),
                }
            }
            Ok(Update::Finished { id, problem }) => {
                take_back(&mut asked);
                let (mut place, mut stopped) = (None, false);
                drive(&mut |drive| {
                    drive.turns.retain(|turn| Some(turn) != id.as_ref());
                    stopped = std::mem::take(&mut drive.stopped);
                    place = drive.place.clone();
                });
                let by_user = problem.as_deref() == Some("stopped");
                // Nobody waits for what it started by itself.
                if !theirs || (by_user && (stopped || id.is_none())) {
                    save(&agent);
                    continue;
                }
                let how = match &problem {
                    None => "finished".into(),
                    Some(_) if by_user => agent.tell("was stopped by the user"),
                    Some(problem) => format!("failed: {}", problem.trim_end_matches('.')),
                };
                let said = if said.trim().is_empty() { "(it said nothing)" } else { said.trim() };
                let news = turn(&agent, project, session, place, &how, said);
                agent.send(Command::Session(news));
            }
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => {
                agent.note(format!("fell behind on a session in {name}, so news of it is missing"));
            }
            Err(RecvError::Closed) => break,
        }
    }
    take_back(&mut asked);
    let (mut place, mut unheard) = (None, 0);
    drive(&mut |drive| {
        unheard = std::mem::take(&mut drive.turns).len();
        place = drive.place.clone();
    });
    if unheard > 0 {
        let news = "Projects were turned off, or it was deleted, before it got to this.";
        let news = turn(&agent, project, session, place, "is gone", news);
        agent.send(Command::Session(news));
    }
    agent.driving.lock().unwrap().followed.retain(|one| *one != key);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_restart_doesnt_lose_what_they_wait_for() {
        let folder = tempfile::tempdir().unwrap();
        let agent = crate::tools::tests::agent(folder.path(), Default::default());
        let place = Some(Place { addon: "discord".into(), to: json!({"channel": "10"}) });
        let drive = |session: &str, turns: &[&str], place: Option<Place>| Drive {
            project: "pond".into(),
            session: session.into(),
            place,
            turns: turns.iter().map(|turn| turn.to_string()).collect(),
            stopped: false,
        };
        let waiting = vec![drive("a", &["1", "2"], place.clone()), drive("b", &[], None)];
        *agent.driving.lock().unwrap() = Driving { waiting, ..Driving::default() };
        save(&agent);
        let news = lost(&agent).unwrap();
        assert_eq!(news.len(), 1, "one has nothing left to do");
        assert!(news[0].text.contains("Session: a") && news[0].text.contains("goes back"));
        assert_eq!(Place::of(&news[0].why), place, "their reply goes where they were asked");
        assert!(lost(&agent).unwrap().is_empty(), "only once");
    }
}
