//! Questions for the user, with buttons in a DM. Discord says who pressed one, so only the user's
//! own account can answer. Everyone else only sees that they're waiting: a command can have
//! something private in it.

use crate::api::{Api, id};
use crate::note;
use chameleon_addon::{say, user};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io;

/// Room for one question in an embed. What doesn't fit can't be said yes to here, because nobody
/// should agree to something they can't see.
const LONGEST: usize = 3800;
const LONGEST_TITLE: usize = 250;
const LONGEST_WHY: usize = 1000;
const LONGEST_LABEL: usize = 80;
/// Whose words these are. The account is the agent's, so the message has to say it.
const ASKER: &str = "Chameleon";
/// The strip beside a question, before and after it's answered.
const WAITING: u32 = 0xe3a94f;
const YES: u32 = 0x57a05b;
const NO: u32 = 0xc9523c;
const NOBODY: u32 = 0x7a7f78;
/// Discord's names for the parts of its buttons.
const ROW: u8 = 1;
const BUTTON: u8 = 2;
const GREY: u8 = 2;
const GREEN: u8 = 3;
const RED: u8 = 4;
const PRESSED: u64 = 3;
/// Ways to answer a press: with a message, or by only saying it arrived.
const MESSAGE: u8 = 4;
const ARRIVED: u8 = 6;
/// Only for whoever pressed.
const PRIVATE: u64 = 1 << 6;

pub struct Questions<'a> {
    api: &'a Api,
    /// The user's own ID. Without it, nobody can answer here.
    you: Option<String>,
    /// The DM with them.
    dm: Option<String>,
    /// By the message each one is in. A button from before a restart isn't in here, so it can't
    /// answer a newer question with the same number.
    waiting: BTreeMap<String, Waiting>,
}

struct Waiting {
    ask: u64,
    embed: Value,
}

impl<'a> Questions<'a> {
    pub fn new(api: &'a Api, you: Option<String>) -> Questions<'a> {
        Questions { api, you, dm: None, waiting: BTreeMap::new() }
    }

    pub fn ask(&mut self, question: &Value) -> io::Result<()> {
        let asked = self.send(question);
        let channel = question["to"]["channel"].as_str().unwrap_or_default();
        if let Some(text) = question["note"].as_str()
            && self.dm.as_deref() != Some(channel)
        {
            note(self.api, channel, text)?;
        }
        asked
    }

    fn send(&mut self, question: &Value) -> io::Result<()> {
        let (Some(ask), Some(you)) = (question["ask"].as_u64(), &self.you) else { return Ok(()) };
        if self.dm.is_none() {
            let dm = self.api.post("/users/@me/channels", &json!({"recipient_id": id(you)?}))?;
            self.dm = dm["id"].as_str().map(String::from);
        }
        let dm = id(self.dm.as_deref().unwrap_or_default())?;
        let (embed, fits) = words(question);
        let button = |style, label: &str, id: &str| json!({"type": BUTTON, "style": style, "label": label, "custom_id": id});
        let mut buttons = vec![button(GREEN, "Yes", "yes"), button(RED, "No", "no")];
        if let Some(all) = question["all"].as_str() {
            let label = cut(&format!("Yes to all {all}"), LONGEST_LABEL);
            buttons.insert(1, button(GREY, &label, "all"));
        }
        let mut message = json!({"embeds": [embed], "allowed_mentions": {"parse": []}});
        if fits {
            message["components"] = json!([{"type": ROW, "components": buttons}]);
        }
        let sent = self.api.post(&format!("/channels/{dm}/messages"), &message)?;
        if let Some(sent) = sent["id"].as_str() {
            self.waiting.insert(sent.into(), Waiting { ask, embed });
        }
        Ok(())
    }

    /// Someone pressed a button. The question is over once Chameleon says so.
    pub fn pressed(&self, press: &Value) -> io::Result<()> {
        if press["type"] != PRESSED {
            return Ok(());
        }
        let who = [&press["user"]["id"], &press["member"]["user"]["id"]];
        let who = who.into_iter().find_map(Value::as_str);
        let is_you = who.is_some() && who == self.you.as_deref();
        let question = self.waiting.get(press["message"]["id"].as_str().unwrap_or_default());
        let allow = match press["data"]["custom_id"].as_str() {
            Some("yes") => Some((true, false)),
            Some("all") => Some((true, true)),
            Some("no") => Some((false, false)),
            _ => None,
        };
        let answer = match (question, allow) {
            _ if !is_you => Err(format!("Only their {} can answer this.", user())),
            (Some(question), Some((allow, all))) => {
                Ok(json!({"answer": question.ask, "allow": allow, "all": all}))
            }
            _ => Err("That question is over.".into()),
        };
        let answered = match &answer {
            Ok(_) => json!({"type": ARRIVED}),
            Err(why) => json!({"type": MESSAGE, "data": {"content": why, "flags": PRIVATE}}),
        };
        if let Ok(answer) = answer {
            say(&answer)?;
        }
        let token = press["token"].as_str().unwrap_or_default();
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        let token: String = token.chars().filter(|c| plain(*c)).collect();
        let press = id(press["id"].as_str().unwrap_or_default())?;
        self.api.post(&format!("/interactions/{press}/{token}/callback"), &answered).map(drop)
    }

    /// Shows how a question ended, and takes its buttons away.
    pub fn over(&mut self, ask: u64, allowed: Option<bool>) -> io::Result<()> {
        let Some(message) = self.waiting.iter().find(|(_, one)| one.ask == ask) else {
            return Ok(());
        };
        let message = message.0.clone();
        let Some(Waiting { mut embed, .. }) = self.waiting.remove(&message) else { return Ok(()) };
        let (how, colour) = match allowed {
            Some(true) => ("You said yes", YES),
            Some(false) => ("You said no", NO),
            None => ("Nobody answered, so no", NOBODY),
        };
        embed["color"] = colour.into();
        embed["footer"] = json!({"text": how});
        let path = format!("/channels/{}/messages/{message}", self.dm.as_deref().unwrap_or("0"));
        self.api.patch(&path, &json!({"embeds": [embed], "components": []})).map(drop)
    }
}

/// Whether a message is one of these, answered or not.
pub fn is_question(message: &Value) -> bool {
    let has = |key: &str| message[key].as_array().is_some_and(|all| !all.is_empty());
    has("components") || (has("embeds") && message["embeds"][0]["author"]["name"] == ASKER)
}

/// How Discord counts letters.
fn size(text: &str) -> usize {
    text.encode_utf16().count()
}

fn cut(text: &str, most: usize) -> String {
    if size(text) <= most {
        return text.into();
    }
    // Some letters count as two.
    let start: String = text.chars().take(most / 2 - 3).collect();
    format!("{start}...")
}

/// The question, and whether all of it fits.
fn words(question: &Value) -> (Value, bool) {
    let part = |key: &str| question[key].as_str().unwrap_or_default().trim();
    let (first, rest) = part("what").split_once('\n').unwrap_or((part("what"), ""));
    let who = if part("who").is_empty() { "Your agent" } else { part("who") };
    // Whatever's in it only ever looks like itself.
    let mut title = String::new();
    for letter in format!("{who} wants to {first}").chars() {
        if "\\*_~`|[]()<>#".contains(letter) {
            title.push('\\');
        }
        title.push(letter);
    }
    let fits = size(&title) <= LONGEST_TITLE && size(rest) <= LONGEST;
    let changes = |line: &str| line.starts_with(['+', '-']);
    let language = match rest {
        "" => "",
        _ if first.ends_with("run a command") => "bash",
        _ if rest.lines().all(changes) => "diff",
        _ => "",
    };
    // Nothing in it can end the block early.
    let block =
        |text: &str| format!("```{language}\n{}\n```", text.replace("```", "`\u{200b}`\u{200b}`"));
    let mut embed = json!({"author": {"name": ASKER}, "title": cut(&title, LONGEST_TITLE),
        "color": WAITING});
    if !fits {
        let start = if rest.is_empty() { String::new() } else { block(&cut(rest, 600)) };
        let more = "It's too long to show here, so please answer in Chameleon.";
        embed["description"] = format!("{start}\n{more}").into();
    } else if !rest.is_empty() {
        embed["description"] = block(rest).into();
    }
    if !part("why").is_empty() {
        let why = cut(part("why"), LONGEST_WHY);
        embed["fields"] = json!([{"name": "Why it's asking", "value": why}]);
    }
    (embed, fits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hear::tests::pretend;

    fn question(what: &str) -> Value {
        json!({"ask": 7, "who": "Moth", "what": what, "why": "Deletes files",
            "all": "commands in this chat", "to": {"channel": "10"}, "note": "Waiting."})
    }

    #[test]
    fn only_the_user_can_answer() {
        let done = || json!({});
        let (base, asked) = pretend(vec![
            json!({"id": "99"}),
            json!({"id": "500"}),
            done(),
            done(),
            done(),
            done(),
        ]);
        let api = Api::new(&base, "t");
        let mut questions = Questions::new(&api, Some("2".into()));
        questions.ask(&question("run a command\nrm x")).unwrap();
        let press = |who: &str, message: &str| {
            json!({"type": 3, "id": "600", "token": "a/../b", "user": {"id": who},
                "message": {"id": message}, "data": {"custom_id": "yes"}})
        };
        questions.pressed(&press("3", "500")).unwrap();
        questions.pressed(&press("2", "500")).unwrap();
        questions.over(7, Some(true)).unwrap();
        assert!(questions.waiting.is_empty());
        questions.over(7, None).unwrap();
        let callback = "POST /interactions/600/a..b/callback";
        assert_eq!(
            asked.join().unwrap(),
            [
                "POST /users/@me/channels",
                "POST /channels/99/messages",
                "POST /channels/10/messages",
                callback,
                callback,
                "PATCH /channels/99/messages/500"
            ]
        );
    }

    #[test]
    fn without_an_id_nobody_is_asked() {
        let (base, asked) = pretend(vec![json!({})]);
        let api = Api::new(&base, "t");
        Questions::new(&api, None).ask(&question("look")).unwrap();
        assert_eq!(asked.join().unwrap(), ["POST /channels/10/messages"]);
    }

    #[test]
    fn shows_all_of_it_or_takes_no_answer() {
        let (embed, fits) = words(&question("run a command\necho ``` hi"));
        assert!(fits && embed["title"] == "Moth wants to run a command", "{embed}");
        let text = embed["description"].as_str().unwrap();
        assert!(text.starts_with("```bash\n") && text.matches("```").count() == 2, "{text}");
        assert_eq!(embed["fields"][0]["value"], "Deletes files");
        let (embed, _) = words(&question("change a.md\n- x\n+ y"));
        assert!(embed["description"].as_str().unwrap().starts_with("```diff\n"));
        let (embed, _) = words(&question("use **[x](y)**"));
        assert_eq!(embed["title"], r"Moth wants to use \*\*\[x\]\(y\)\*\*");
        for long in ["🐸".repeat(1901), format!("run a command\n{}", "🐸".repeat(1901))] {
            let (embed, fits) = words(&question(&long));
            assert!(!fits && embed["description"].as_str().unwrap().contains("in Chameleon"));
            assert!(size(embed["title"].as_str().unwrap()) <= 256);
        }
        assert!(is_question(&json!({"components": [], "embeds": [embed]})), "answered ones too");
        assert!(!is_question(&json!({"components": [], "embeds": []})));
    }
}
