//! Waking an agent for something that happened. Chameleon doesn't know what Discord or a
//! doorbell is: an add-on, or anything that can run `chameleon wake`, says what happened, and
//! the user's rules decide who it wakes. `missed.rs` has what no rule wanted.

use crate::files::{self, invalid};
use crate::heartbeat::Every;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::{fs, io};

const REMEMBERED: usize = 500;
/// A chat that never goes quiet still wakes them after this many times the wait.
const LONGEST: u64 = 10;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// What happened, such as `discord.mention`.
    pub on: String,
    /// So the same thing never wakes someone twice.
    pub id: Option<String>,
    /// Who it's from: something that stays the same, and what to call them.
    pub from: Option<String>,
    pub name: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// Where an answer goes. Only the add-on needs to understand it. Events with the same one
    /// are one conversation.
    pub reply_to: Option<Value>,
}

impl Event {
    /// What it is and who it's from.
    pub fn title(&self) -> String {
        match (&self.name, &self.from) {
            (Some(name), Some(from)) => format!("{} from {name} ({from})", self.on),
            (Some(who), None) | (None, Some(who)) => format!("{} from {who}", self.on),
            (None, None) => self.on.clone(),
        }
    }
}

/// `[[wake]]` in `profile.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// `discord.mention`, or `discord.*` for everything from it.
    pub on: String,
    /// Only from these. Empty is anyone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
    /// What the agent is told with it.
    pub message: Option<String>,
    /// Waits until nothing has come for this long, then wakes them once.
    pub settle: Option<Pause>,
    /// Anything sooner waits, and arrives together.
    pub at_most_every: Option<Every>,
    pub quiet: Option<Quiet>,
}

/// Hours when a rule doesn't wake them. What comes then wakes them when it's over.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quiet {
    pub from: Clock,
    pub to: Clock,
    /// Who still gets through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
}

/// A time of day, such as `23:00`, on this computer's clock.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Clock {
    minute: u16,
}

impl TryFrom<String> for Clock {
    type Error = io::Error;

    fn try_from(text: String) -> io::Result<Clock> {
        let parts = text.trim().split_once(':');
        let parts = parts.and_then(|(h, m)| Some((h.parse::<u16>().ok()?, m.parse::<u16>().ok()?)));
        match parts {
            Some((hour @ 0..24, minute @ 0..60)) => Ok(Clock { minute: hour * 60 + minute }),
            _ => Err(invalid("use a time of day like 23:00")),
        }
    }
}

impl From<Clock> for String {
    fn from(clock: Clock) -> String {
        format!("{:02}:{:02}", clock.minute / 60, clock.minute % 60)
    }
}

/// A short wait, such as `30s` or `2m`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Pause {
    seconds: u64,
}

impl TryFrom<String> for Pause {
    type Error = io::Error;

    fn try_from(text: String) -> io::Result<Pause> {
        let seconds = match text.trim().strip_suffix('s') {
            Some(seconds) => seconds.trim().parse().ok(),
            None => Every::try_from(text).ok().map(|every| every.duration().as_secs()),
        };
        match seconds {
            Some(seconds @ 1..=3600) => Ok(Pause { seconds }),
            _ => Err(invalid("use a wait like 30s or 2m, up to 1h")),
        }
    }
}

impl From<Pause> for String {
    fn from(pause: Pause) -> String {
        match pause.seconds {
            seconds if seconds % 60 == 0 => format!("{}m", seconds / 60),
            seconds => format!("{seconds}s"),
        }
    }
}

/// Now, as seconds since 1970 and as a time of day.
#[derive(Debug, Clone, Copy)]
pub struct Moment {
    pub at: u64,
    pub clock: Clock,
}

impl Moment {
    pub fn now() -> Moment {
        let now = jiff::ZonedDateTime::now();
        let minute = now.hour() as u16 * 60 + now.minute() as u16;
        Moment { at: now.timestamp().as_second().max(0) as u64, clock: Clock { minute } }
    }
}

impl Quiet {
    fn holds(&self, event: &Event, now: Clock) -> bool {
        let (from, to, now) = (self.from.minute, self.to.minute, now.minute);
        let quiet = if from <= to { from <= now && now < to } else { from <= now || now < to };
        quiet && !event.from.as_ref().is_some_and(|from| self.except.contains(from))
    }
}

impl Rule {
    pub fn new(on: impl Into<String>) -> Rule {
        Rule { on: on.into(), ..Rule::default() }
    }

    /// Whether it's about this kind of thing, whoever it's from.
    pub fn covers(&self, on: &str) -> bool {
        match self.on.strip_suffix('*') {
            Some(start) => on.starts_with(start),
            None => on == self.on,
        }
    }

    fn matches(&self, event: &Event) -> bool {
        let from = event.from.as_ref();
        self.covers(&event.on)
            && (self.from.is_empty() || from.is_some_and(|from| self.from.contains(from)))
    }

    /// Two rules can be for the same thing from different people.
    pub fn same(&self, other: &Rule) -> bool {
        self.key() == other.key()
    }

    fn key(&self) -> String {
        format!("{} {}", self.on, self.from.join(","))
    }

    /// What it's for.
    pub fn title(&self) -> String {
        match &self.from[..] {
            [] => self.on.clone(),
            from => format!("{}, only from {}", self.on, from.join(", ")),
        }
    }

    /// All of it, in words.
    pub fn say(&self) -> String {
        let mut text = self.title();
        if let Some(settle) = self.settle {
            text.push_str(&format!("; waits for {} of quiet", String::from(settle)));
        }
        if let Some(every) = self.at_most_every {
            text.push_str(&format!("; at most every {}", String::from(every)));
        }
        if let Some(Quiet { from, to, except }) = &self.quiet {
            let (from, to) = (String::from(*from), String::from(*to));
            text.push_str(&format!("; held from {from} to {to}"));
            if !except.is_empty() {
                text.push_str(&format!(", except from {}", except.join(", ")));
            }
        }
        if let Some(message) = &self.message {
            text.push_str(&format!("; says \"{}\"", message.trim()));
        }
        text
    }
}

/// The rule for an event. One about certain people comes before one about everyone, and an
/// exact name before a `*`.
fn rule_for<'a>(rules: &'a [Rule], event: &Event) -> Option<&'a Rule> {
    let matching = rules.iter().filter(|rule| rule.matches(event));
    matching.min_by_key(|rule| (rule.from.is_empty(), rule.on.ends_with('*')))
}

/// What's happened lately. Saved, so a restart doesn't lose or repeat anything.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lately {
    seen: VecDeque<String>,
    /// By the rule's key.
    rules: BTreeMap<String, Held>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Held {
    last: u64,
    waiting: Vec<Waiting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Waiting {
    /// The add-on it came from, or an empty name.
    addon: String,
    at: u64,
    event: Event,
}

/// Where an event ended up.
#[derive(Debug, PartialEq)]
pub enum Taken {
    /// It wakes them, now or later.
    Held,
    /// No rule wants it.
    Missed,
    /// It's been here before.
    Repeat,
}

/// One conversation's events, which belong in one message.
#[derive(Debug, Clone, PartialEq)]
pub struct Woken {
    pub rule: Rule,
    /// The add-on they came from. Empty if they need no answer.
    pub addon: String,
    pub reply_to: Option<Value>,
    pub events: Vec<Event>,
}

impl Lately {
    pub fn load(run: &Path) -> io::Result<Lately> {
        // A damaged file only risks a repeat.
        Ok(serde_json::from_str(&files::read(&run.join("wake.json"))?).unwrap_or_default())
    }

    pub fn save(&self, run: &Path) -> io::Result<()> {
        fs::create_dir_all(run)?;
        files::write(&run.join("wake.json"), &serde_json::to_string(self)?)
    }

    pub fn add(&mut self, rules: &[Rule], addon: &str, event: &Event, at: u64) -> Taken {
        if let Some(id) = &event.id {
            let id = format!("{} {id}", event.on);
            if self.seen.contains(&id) {
                return Taken::Repeat;
            }
            self.seen.push_back(id);
            if self.seen.len() > REMEMBERED {
                self.seen.pop_front();
            }
        }
        let Some(rule) = rule_for(rules, event) else { return Taken::Missed };
        let waiting = Waiting { addon: addon.into(), at, event: event.clone() };
        self.rules.entry(rule.key()).or_default().waiting.push(waiting);
        Taken::Held
    }

    /// Events whose rule is gone.
    pub fn orphans(&mut self, rules: &[Rule]) -> Vec<Event> {
        let gone = |key: &String| rules.iter().all(|rule| rule.key() != *key);
        let gone: Vec<_> = self.rules.keys().filter(|key| gone(key)).cloned().collect();
        let held = gone.iter().filter_map(|key| self.rules.remove(key));
        held.flat_map(|held| held.waiting).map(|waiting| waiting.event).collect()
    }

    pub fn is_waiting(&self) -> bool {
        self.rules.values().any(|held| !held.waiting.is_empty())
    }

    /// Everything that's time for, with each conversation in one piece.
    pub fn ready(&mut self, rules: &[Rule], now: Moment) -> Vec<Woken> {
        self.ready_from(rules, now, |_, _| true)
    }

    /// The same, only from a conversation they're already in.
    pub fn ready_in(&mut self, rules: &[Rule], now: Moment, woken: &Woken) -> Vec<Woken> {
        self.ready_from(rules, now, |addon, to| woken.is_from(addon, to))
    }

    fn ready_from(
        &mut self,
        rules: &[Rule],
        now: Moment,
        wanted: impl Fn(&str, &Option<Value>) -> bool,
    ) -> Vec<Woken> {
        let mut ready = vec![];
        for rule in rules {
            let Some(held) = self.rules.get_mut(&rule.key()) else { continue };
            // Also if the clock went back.
            let passed = |since: u64, wait: u64| now.at >= since + wait || now.at < since;
            let every = rule.at_most_every.map_or(0, |every| every.duration().as_secs());
            if !passed(held.last, every) {
                continue;
            }
            let (kept, free): (Vec<_>, Vec<_>) =
                std::mem::take(&mut held.waiting).into_iter().partition(|w| {
                    !wanted(&w.addon, &w.event.reply_to)
                        || rule.quiet.as_ref().is_some_and(|q| q.holds(&w.event, now.clock))
                });
            held.waiting = kept;
            let mut conversations: Vec<Vec<Waiting>> = vec![];
            for one in free {
                let same = |other: &Waiting| match (&one.event.reply_to, &other.event.reply_to) {
                    (None, None) => true,
                    (one_to, other_to) => one_to == other_to && one.addon == other.addon,
                };
                match conversations.iter_mut().find(|all| same(&all[0])) {
                    Some(all) => all.push(one),
                    None => conversations.push(vec![one]),
                }
            }
            for all in conversations {
                let settle = rule.settle.map_or(0, |settle| settle.seconds);
                let (first, latest) = (all[0].at, all[all.len() - 1].at);
                if !passed(latest, settle) && !passed(first, settle * LONGEST) {
                    held.waiting.extend(all);
                    continue;
                }
                held.last = now.at;
                ready.push(Woken {
                    rule: rule.clone(),
                    addon: all[0].addon.clone(),
                    reply_to: all[0].event.reply_to.clone(),
                    events: all.into_iter().map(|waiting| waiting.event).collect(),
                });
            }
        }
        ready
    }
}

impl Woken {
    /// Whether it's from somewhere an answer goes, and that's the same place.
    pub fn is_from(&self, addon: &str, reply_to: &Option<Value>) -> bool {
        reply_to.is_some() && self.reply_to == *reply_to && self.addon == addon
    }

    pub fn on(&self) -> &str {
        self.events.first().map_or("", |event| &event.on)
    }

    /// What the agent reads.
    pub fn text(&self) -> String {
        let reply = if self.reply_to.is_some() { " Your reply goes back to them." } else { "" };
        let mut text = format!("[Woken by the rule for {}.{reply}]\n\n", self.rule.title());
        for event in &self.events {
            text.push_str(&format!("{}:\n{}\n\n", event.title(), event.text.trim()));
        }
        text.push_str(self.rule.message.as_deref().unwrap_or_default());
        text.trim().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(on: &str, id: &str, from: &str) -> Event {
        Event { on: on.into(), id: Some(id.into()), from: Some(from.into()), ..Event::default() }
    }

    #[test]
    fn a_conversation_they_are_in_can_go_first() {
        let rules = [Rule::new("chat.*")];
        let mut lately = Lately::default();
        let said = |id: &str, to: &str| Event {
            reply_to: Some(json!({"channel": to})),
            ..event("chat.new", id, "bee")
        };
        lately.add(&rules, "chat", &said("1", "moss"), 1);
        let woken = lately.ready(&rules, noon(1)).remove(0);
        lately.add(&rules, "chat", &said("2", "mud"), 2);
        lately.add(&rules, "chat", &said("3", "moss"), 2);
        let more = lately.ready_in(&rules, noon(2), &woken);
        assert_eq!((more.len(), more[0].events[0].id.as_deref()), (1, Some("3")));
        assert_eq!(lately.ready(&rules, noon(3))[0].events[0].id.as_deref(), Some("2"));
    }

    fn at(at: u64, clock: &str) -> Moment {
        Moment { at, clock: clock.to_owned().try_into().unwrap() }
    }

    fn noon(seconds: u64) -> Moment {
        at(seconds, "12:00")
    }

    #[test]
    fn wakes_once_for_what_the_rules_want() {
        let rules = [Rule { from: vec!["bee".into()], ..Rule::new("chat.*") }];
        let mut lately = Lately::default();
        assert_eq!(lately.add(&rules, "", &event("mail.new", "1", "bee"), 1), Taken::Missed);
        assert_eq!(lately.add(&rules, "", &event("chat.new", "0", "wasp"), 1), Taken::Missed);
        assert_eq!(lately.add(&rules, "", &event("chat.new", "1", "bee"), 1), Taken::Held);
        assert_eq!(lately.add(&rules, "", &event("chat.new", "1", "bee"), 1), Taken::Repeat);
        assert_eq!(lately.ready(&rules, noon(100)).len(), 1);
        assert!(lately.ready(&rules, noon(100)).is_empty());
    }

    #[test]
    fn holds_things_that_come_too_soon() {
        let every = "10m".to_owned().try_into().ok();
        let rules = [Rule { at_most_every: every, ..Rule::new("mail.new") }];
        let mut lately = Lately::default();
        lately.add(&rules, "", &event("mail.new", "1", "a"), 1000);
        assert_eq!(lately.ready(&rules, noon(1000)).len(), 1);
        for id in ["2", "3"] {
            lately.add(&rules, "", &event("mail.new", id, "a"), 1001);
        }
        let folder = tempfile::tempdir().unwrap();
        lately.save(folder.path()).unwrap();
        let mut lately = Lately::load(folder.path()).unwrap();
        assert!(lately.ready(&rules, noon(1599)).is_empty());
        assert_eq!(lately.ready(&rules, noon(1600))[0].events.len(), 2, "both at once");
    }

    #[test]
    fn each_conversation_wakes_them_once() {
        let rules = [Rule::new("chat.new")];
        let mut lately = Lately::default();
        for (id, channel) in [("1", "a"), ("2", "b"), ("3", "a")] {
            let reply_to = Some(json!({"channel": channel}));
            let event = Event { reply_to, text: id.into(), ..event("chat.new", id, "bee") };
            lately.add(&rules, "chat", &event, 1);
        }
        let ready = lately.ready(&rules, noon(1));
        assert_eq!(ready.len(), 2);
        assert_eq!(
            ready[0].text(),
            "[Woken by the rule for chat.new. Your reply goes back to them.]\n\n\
             chat.new from bee:\n1\n\nchat.new from bee:\n3"
        );
    }

    #[test]
    fn waits_for_a_burst_to_settle_but_not_forever() {
        let settle = "30s".to_owned().try_into().ok();
        let rules = [Rule { settle, ..Rule::new("chat.new") }];
        let mut lately = Lately::default();
        for second in [100, 120, 140] {
            lately.add(&rules, "", &event("chat.new", &second.to_string(), "a"), second);
        }
        assert!(lately.ready(&rules, noon(169)).is_empty());
        assert_eq!(lately.ready(&rules, noon(170))[0].events.len(), 3);
        for second in (1000..1281).step_by(20) {
            lately.add(&rules, "", &event("chat.new", &second.to_string(), "a"), second);
        }
        assert!(lately.ready(&rules, noon(1299)).is_empty());
        assert_eq!(lately.ready(&rules, noon(1301)).len(), 1, "it never went quiet");
    }

    #[test]
    fn quiet_hours_let_some_people_through() {
        let clock = |text: &str| text.to_owned().try_into().unwrap();
        let quiet = Quiet { from: clock("23:00"), to: clock("08:00"), except: vec!["you".into()] };
        let rules = [Rule { quiet: Some(quiet), ..Rule::new("chat.new") }];
        let mut lately = Lately::default();
        lately.add(&rules, "", &event("chat.new", "1", "bee"), 1);
        lately.add(&rules, "", &event("chat.new", "2", "you"), 1);
        let ready = lately.ready(&rules, at(2, "23:30"));
        assert_eq!((ready.len(), ready[0].events[0].from.as_deref()), (1, Some("you")));
        assert!(lately.ready(&rules, at(3, "07:59")).is_empty());
        assert_eq!(lately.ready(&rules, at(4, "08:00")).len(), 1);
    }

    #[test]
    fn a_rule_about_someone_beats_one_about_everyone() {
        let every = "1h".to_owned().try_into().ok();
        let everyone = Rule { at_most_every: every, ..Rule::new("chat.new") };
        let you = Rule { from: vec!["you".into()], ..Rule::new("chat.*") };
        let rules = [everyone, you.clone()];
        let mut lately = Lately::default();
        lately.add(&rules, "", &event("chat.new", "1", "bee"), 1);
        lately.ready(&rules, noon(10_000));
        lately.add(&rules, "", &event("chat.new", "2", "bee"), 10_001);
        lately.add(&rules, "", &event("chat.new", "3", "you"), 10_001);
        let ready = lately.ready(&rules, noon(10_001));
        assert_eq!((ready.len(), &ready[0].rule), (1, &you), "the hour is only for the others");
        assert_eq!(lately.orphans(&rules[1..]).len(), 1);
        assert!(!lately.is_waiting());
    }

    #[test]
    fn times_that_make_no_sense_are_errors() {
        for clock in ["24:00", "8", "12:60", ""] {
            assert!(Clock::try_from(clock.to_owned()).is_err(), "{clock}");
        }
        for pause in ["0s", "2h", "soon"] {
            assert!(Pause::try_from(pause.to_owned()).is_err(), "{pause}");
        }
        assert_eq!(String::from(Pause::try_from("90s".to_owned()).unwrap()), "90s");
        assert_eq!(String::from(Clock::try_from("8:05".to_owned()).unwrap()), "08:05");
    }
}
