//! Background review: once a chat goes quiet, a copy of the agent reads it over and saves what
//! they missed. It has the memory tools and nothing else.

use crate::agent::{Agent, find_pi};
use chameleon_core::files::{self, invalid};
use chameleon_core::instructions;
use chameleon_core::profile::Profile;
use chameleon_core::transcript::Records;
use chameleon_engine::{Event, Message, Session, ToolServer, Usage};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use std::{fs, io};

/// How much of a chat it reads at once, in bytes. The rest is next.
const MOST: usize = 100_000;
const REVIEW_FOR: Duration = Duration::from_secs(600);

/// How far it's got.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    record: String,
    line: usize,
}

impl Place {
    fn load(run: &Path) -> io::Result<Option<Place>> {
        Ok(serde_json::from_str(&files::read(&run.join("review.json"))?).ok())
    }

    fn save(&self, run: &Path) -> io::Result<()> {
        fs::create_dir_all(run)?;
        files::write(&run.join("review.json"), &serde_json::to_string(self)?)
    }
}

/// Some of a chat, and where it ends.
struct Unread {
    text: String,
    end: Place,
}

/// Called before each message is written down, so it starts with the first one after it's turned on.
pub fn follow(profile: &Profile, run: &Path) -> io::Result<()> {
    if !profile.is_reviewed() {
        return match fs::remove_file(run.join("review.json")) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    if Place::load(run)?.is_none() {
        let last = Records::new(profile.folder.join("transcripts")).since("", 0)?.pop();
        let last = last.map(|(record, line, _)| Place { record, line });
        last.unwrap_or_default().save(run)?;
    }
    Ok(())
}

/// The next chat that hasn't been reviewed.
fn unread(profile: &Profile, run: &Path) -> io::Result<Option<Unread>> {
    let records = Records::new(profile.folder.join("transcripts"));
    let Some(place) = Place::load(run)? else { return Ok(None) };
    let Some((record, count, lines)) = records.since(&place.record, place.line)?.into_iter().next()
    else {
        return Ok(None);
    };
    let mut text = lines.join("\n\n");
    if text.len() > MOST {
        // The end matters most, and a whole one can be more than a model can read.
        let cut = (text.len() - MOST..).find(|at| text.is_char_boundary(*at)).unwrap_or(0);
        text = format!("(the start is left out)\n{}", &text[cut..]);
    }
    Ok(Some(Unread { text, end: Place { record, line: count } }))
}

/// Reviews one chat. False if there was nothing to review.
pub async fn run(agent: &Agent, program: &Path) -> io::Result<(bool, Usage)> {
    let profile = agent.profile()?;
    let run = agent.home.run().join(&agent.id);
    let Some(unread) = unread(&profile, &run)? else { return Ok((false, Usage::default())) };
    let home = agent.home.clone();
    let tools = ToolServer {
        program: program.into(),
        args: ["tools", &home.path().display().to_string(), &agent.id, "review"]
            .map(String::from)
            .to_vec(),
        check: false,
    };
    // On its own thread, because the system keyring blocks.
    let prepare = move || {
        let (engine, agent) =
            profile.engine_for(&home, "review", instructions::review(&profile)?, Some(tools))?;
        let (mut launch, protocol) = engine.prepare(&agent)?;
        find_pi(&home, &mut launch)?;
        Ok::<_, io::Error>((launch, protocol))
    };
    let prepared = tokio::task::spawn_blocking(prepare).await.map_err(io::Error::other)?;
    let (launch, protocol) = prepared?;
    let mut session = Session::start(launch, protocol).await?;
    let mut usage = Usage::default();
    let message = Message::from(&*format!("The chat:\n\n{}", unread.text));
    let read = async {
        loop {
            match session.next().await {
                Event::Ready => session.prompt(&message),
                Event::Usage(now) => usage = now,
                Event::Done => return Ok(()),
                Event::Failed(why) | Event::Exited(why) => return Err(io::Error::other(why)),
                _ => {}
            }
        }
    };
    let read = tokio::time::timeout(REVIEW_FOR, read).await;
    session.close().await;
    read.map_err(|_| invalid("it took too long"))??;
    unread.end.save(&run)?;
    Ok((true, usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chameleon_core::profile::MemoryStyle;
    use chameleon_core::transcript::Transcript;

    #[tokio::test]
    async fn reads_each_line_once_and_nothing_from_before() {
        let folder = tempfile::tempdir().unwrap();
        let agent = crate::tools::tests::agent(folder.path(), Default::default());
        let mut profile = agent.profile().unwrap();
        profile.settings.transcripts = true;
        profile.settings.memory = MemoryStyle::File;
        profile.settings.background_review = true;
        let run = folder.path().join("run");
        let records = profile.folder.join("transcripts");
        let mut old = Transcript::create(&records).unwrap();
        old.add("Robin", "from before", &[]).unwrap();
        follow(&profile, &run).unwrap();
        assert!(unread(&profile, &run).unwrap().is_none());

        old.add("Robin", "I moved to a boat", &[]).unwrap();
        old.add("tool", "run: ls", &[]).unwrap();
        let mut new = Transcript::create(&records).unwrap();
        new.add("Robin", "hello again", &[]).unwrap();
        let first = unread(&profile, &run).unwrap().unwrap();
        assert_eq!(first.text, "Robin: I moved to a boat");
        first.end.save(&run).unwrap();
        follow(&profile, &run).unwrap();
        let second = unread(&profile, &run).unwrap().unwrap();
        assert_eq!(second.text, "Robin: hello again");
        second.end.save(&run).unwrap();
        assert!(unread(&profile, &run).unwrap().is_none());

        profile.settings.background_review = false;
        new.add("Robin", "just between us", &[]).unwrap();
        follow(&profile, &run).unwrap();
        profile.settings.background_review = true;
        follow(&profile, &run).unwrap();
        assert!(unread(&profile, &run).unwrap().is_none());
    }
}
