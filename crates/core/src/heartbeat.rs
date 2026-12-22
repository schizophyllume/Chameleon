//! A regular wake-up that belongs to an agent, not to a chat.

use crate::files::{self, invalid};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::Duration;

/// `[heartbeat]` in `profile.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    /// Or how long until the next one if they don't choose.
    pub every: Every,
    /// What the agent is told when they wake.
    pub message: String,
    /// Whether they can change the message.
    #[serde(default)]
    pub can_rewrite: bool,
    /// Whether they can choose when the next one is.
    #[serde(default)]
    pub can_choose_next: bool,
}

/// A length of time such as `30m`, `2h` or `1d`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Every {
    minutes: u64,
}

impl Every {
    pub fn duration(self) -> Duration {
        Duration::from_secs(self.minutes * 60)
    }
}

impl TryFrom<String> for Every {
    type Error = io::Error;

    fn try_from(text: String) -> io::Result<Every> {
        let text = text.trim().to_lowercase();
        let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
        let (number, unit) = text.split_at(split);
        let minutes = match unit.trim() {
            "m" | "min" | "mins" | "minute" | "minutes" => 1,
            "h" | "hour" | "hours" => 60,
            "d" | "day" | "days" => 24 * 60,
            _ => 0,
        };
        let minutes = number.parse::<u64>().ok().and_then(|number| number.checked_mul(minutes));
        match minutes {
            // A year is far more than anyone needs, and keeps the arithmetic safe.
            Some(minutes @ 1..=525_600) => Ok(Every { minutes }),
            _ => Err(invalid("use a time like 30m, 2h or 1d")),
        }
    }
}

impl From<Every> for String {
    fn from(every: Every) -> String {
        match every.minutes {
            minutes if minutes % (24 * 60) == 0 => format!("{}d", minutes / (24 * 60)),
            minutes if minutes % 60 == 0 => format!("{}h", minutes / 60),
            minutes => format!("{minutes}m"),
        }
    }
}

/// When it last fired and how that went. Saved, so restarting doesn't reset the timer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Beat {
    /// Seconds since 1970. When it was first noticed, if it has never fired.
    pub last: u64,
    /// When the agent wants the next one.
    #[serde(default)]
    pub chosen: Option<u64>,
    /// None until it has fired once, then why it failed, or an empty string.
    pub problem: Option<String>,
}

impl Beat {
    /// Starts counting from now if nothing is saved.
    pub fn load(run: &Path, now: u64) -> io::Result<Beat> {
        let path = run.join("heartbeat.json");
        // A damaged file only costs one wait, so start again rather than never firing.
        if let Ok(beat) = serde_json::from_str(&files::read(&path)?) {
            return Ok(beat);
        }
        let beat = Beat { last: now, ..Beat::default() };
        beat.save(run)?;
        Ok(beat)
    }

    pub fn save(&self, run: &Path) -> io::Result<()> {
        std::fs::create_dir_all(run)?;
        files::write(&run.join("heartbeat.json"), &serde_json::to_string(self)?)
    }

    pub fn next(&self, every: Every) -> u64 {
        self.chosen.unwrap_or(self.last + every.duration().as_secs())
    }

    /// Also true if the clock went back, which would otherwise stall it.
    pub fn is_due(&self, every: Every, now: u64) -> bool {
        now >= self.next(every) || now + every.duration().as_secs() < self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every(text: &str) -> io::Result<Every> {
        Every::try_from(text.to_owned())
    }

    #[test]
    fn reads_times() {
        assert_eq!(every("90m").unwrap().duration().as_secs(), 5400);
        assert_eq!(String::from(every("120 minutes").unwrap()), "2h");
        assert_eq!(String::from(every("1D").unwrap()), "1d");
        for bad in ["", "0m", "2", "h", "-1h", "99999999999999999999h", "2 weeks"] {
            assert!(every(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_restart_doesnt_reset_it() {
        let folder = tempfile::tempdir().unwrap();
        let hourly = every("1h").unwrap();
        let first = Beat::load(folder.path(), 1000).unwrap();
        assert!(!first.is_due(hourly, 4599) && first.is_due(hourly, 4600));
        assert_eq!(Beat::load(folder.path(), 9999).unwrap(), first);
        let chosen = Beat { chosen: Some(2000), ..first };
        assert!(!chosen.is_due(hourly, 1999) && chosen.is_due(hourly, 2000));
        std::fs::write(folder.path().join("heartbeat.json"), "{broken").unwrap();
        assert_eq!(Beat::load(folder.path(), 50).unwrap().last, 50);
    }
}
