//! The X add-on. The connector looks for mentions, the tools post and read, and setup signs in.

mod account;
mod seen;
mod tools;

use account::{Account, X, current};
use chameleon_addon::{data, invalid, say, setting};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

/// X only charges for what's new, so looking often costs nothing.
const LOOK: Duration = Duration::from_secs(120);
/// The most pages of mentions at once, 100 on each.
const PAGES: usize = 5;

pub fn run(part: &str) -> io::Result<()> {
    // For testing without X.
    let test = std::env::var("CHAMELEON_TEST_X").ok().filter(|_| cfg!(debug_assertions));
    let base = |usual: &str| test.clone().unwrap_or(usual.into());
    let x = X::new(&base("https://api.x.com"));
    match part {
        "connector" => watch(&x, &data()?),
        "tools" => tools::run(&x, &data()?),
        "setup" => set_up(&x, &base("https://x.com")),
        _ => Err(invalid("that isn't a part of it")),
    }
}

fn set_up(x: &X, site: &str) -> io::Result<()> {
    let client = setting("client").ok_or_else(|| invalid("it needs the client ID first"))?;
    let account = match std::env::var("SIGN_IN") {
        Ok(_) => {
            let account = account::sign_in(x, site, client.trim())?;
            say(&json!({"answer": {"account": serde_json::to_string(&account)?}}))?;
            account
        }
        Err(_) => match setting("account") {
            Some(saved) => serde_json::from_str::<Account>(&saved)?,
            None => return Ok(()),
        },
    };
    say(&json!({"says": format!("Signed in as @{}", account.name)}))?;
    say(
        &json!({"note": "X's rules for bots: label the account as automated in its settings, and say in its bio that it's a bot and who runs it."}),
    )
}

fn watch(x: &X, data: &Path) -> io::Result<()> {
    std::thread::spawn(|| {
        // Nothing comes this way, so when it ends, Chameleon is gone.
        let _ = io::stdin().read_to_end(&mut vec![]);
        std::process::exit(0);
    });
    let mut last = String::new();
    loop {
        match look(x, data) {
            Ok(()) => last.clear(),
            // Trying again won't fix it.
            Err(error) if error.kind() == ErrorKind::InvalidInput => return Err(error),
            Err(error) => {
                let error = error.to_string();
                if error != last {
                    eprintln!("{error}");
                }
                last = error;
            }
        }
        sleep(LOOK);
    }
}

/// Tells Chameleon about each new mention, oldest first.
fn look(x: &X, data: &Path) -> io::Result<()> {
    let account = current(x, data)?;
    let start = seen::change(data, |seen| {
        // The first time, only what comes from now on.
        let start = format!("since_id={}", seen.newest.clone().unwrap_or_default());
        match &seen.newest {
            Some(_) => Ok(start),
            None => {
                let since = seen.since.get_or_insert_with(|| {
                    Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
                });
                Ok(format!("start_time={}", account::encoded(since)))
            }
        }
    })?;
    let mut found: Vec<Value> = vec![];
    let mut page = String::new();
    for _ in 0..PAGES {
        let path = format!(
            "/2/users/{}/mentions?max_results=100&tweet.fields=author_id,referenced_tweets&{start}{page}",
            account.id
        );
        let mut said = x.ask(&account.access, "GET", &path, None)?;
        found.extend(said["data"].as_array_mut().map(std::mem::take).unwrap_or_default());
        match said["meta"]["next_token"].as_str() {
            Some(next) => page = format!("&pagination_token={}", account::encoded(next)),
            None => break,
        }
    }
    for post in found.iter().rev() {
        let text = |key: &str| post[key].as_str().unwrap_or_default();
        let (id, from) = (text("id"), text("author_id"));
        let known = seen::change(data, |seen| {
            let tell = from != account.id && seen.mentioned(id, from, text("text"));
            if !tell {
                seen.newest = Some(id.into());
            }
            Ok(tell.then(|| seen.people.get(from).cloned()))
        })?;
        let Some(known) = known else { continue };
        let name = match known {
            Some(name) => name,
            None => {
                let found = x.ask(&account.access, "GET", &format!("/2/users/{from}"), None)?;
                let name = found["data"]["username"].as_str().unwrap_or("someone").to_owned();
                seen::change(data, |seen| {
                    seen.people.insert(from.into(), name.clone());
                    Ok(())
                })?;
                name
            }
        };
        let about = post["referenced_tweets"].as_array().into_iter().flatten();
        let mut about = about.filter(|one| one["type"] == "replied_to");
        let answers = about.next().and_then(|one| one["id"].as_str());
        let answers = answers.map(|id| format!(", answering post {id}")).unwrap_or_default();
        say(&json!({
            "on": "x.mention", "id": id, "from": from, "name": format!("@{name}"),
            "text": format!("(post {id}{answers}. To answer, use the post tool with reply_to)\n{}", text("text")),
        }))?;
        seen::change(data, |seen| {
            seen.newest = Some(id.into());
            Ok(())
        })?;
    }
    Ok(())
}
