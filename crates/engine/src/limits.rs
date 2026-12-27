//! Asking engines how much of the user's plan is used. It costs nothing.

use crate::models::{ask, bare_claude, bare_codex};
use crate::text;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// How long it's for, and which model if it's only for one.
    pub name: String,
    /// In percent.
    pub used: f64,
    /// Seconds since 1970.
    pub resets: Option<i64>,
}

/// Or why the engine wouldn't say.
type Found = Result<Vec<Limit>, String>;

fn claude(message: &Value) -> Option<Found> {
    if message["type"] != "control_response" {
        return None;
    }
    let response = &message["response"];
    if response["subtype"] == "error" {
        return Some(Err(text(&response["error"])));
    }
    let limits = &response["response"]["rate_limits"];
    let read = |name: String, limit: &Value| {
        let resets = limit["resets_at"].as_str().and_then(|at| at.parse::<jiff::Timestamp>().ok());
        let resets = resets.map(|at| at.as_second());
        Some(Limit { name, used: limit["utilization"].as_f64()?, resets })
    };
    let all = [("5 h", "five_hour"), ("Week", "seven_day")];
    let all = all.iter().filter_map(|(name, key)| read((*name).into(), &limits[key]));
    let models = limits["model_scoped"].as_array().into_iter().flatten();
    let models = models.filter_map(|one| read(format!("{} week", text(&one["display_name"])), one));
    // It lists models the user never touches.
    Some(Ok(all.chain(models.filter(|limit| limit.used > 0.0)).collect()))
}

fn codex(message: &Value) -> Option<Found> {
    if message["id"] != 2 {
        return None;
    }
    if let Some(error) = message.get("error") {
        return Some(Err(text(&error["message"])));
    }
    let limits = &message["result"]["rateLimits"];
    let read = |limit: &Value| {
        let name = match limit["windowDurationMins"].as_u64()? {
            10080 => "Week".into(),
            minutes if minutes % 1440 == 0 => format!("{} d", minutes / 1440),
            minutes => format!("{} h", minutes / 60),
        };
        let resets = limit["resetsAt"].as_i64();
        Some(Limit { name, used: limit["usedPercent"].as_f64()?, resets })
    };
    Some(Ok(["primary", "secondary"].iter().filter_map(|key| read(&limits[key])).collect()))
}

pub async fn of_claude(folder: &Path) -> io::Result<Vec<Limit>> {
    let question = json!({"type": "control_request", "request_id": "limits",
        "request": {"subtype": "get_usage", "skip_behaviors": true}});
    ask(bare_claude(folder), vec![question], claude).await?.map_err(io::Error::other)
}

pub async fn of_codex(folder: &Path) -> io::Result<Vec<Limit>> {
    let (launch, questions) = bare_codex(folder, "account/rateLimits/read", json!({}));
    ask(launch, questions, codex).await?.map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_each_engine_says() {
        assert_eq!(claude(&json!({"type": "system"})), None);
        let week = json!({"utilization": 23, "resets_at": "2027-01-02T18:00:00+00:00"});
        let model = |name, used| json!({"display_name": name, "utilization": used});
        let said = json!({"type": "control_response", "response": {"subtype": "success",
            "response": {"rate_limits": {"five_hour": null, "seven_day": week,
                "model_scoped": [model("Fable", 0), model("Opus", 4)]}}}});
        let limit = |name: &str, used, resets| Limit { name: name.into(), used, resets };
        let found = claude(&said).unwrap().unwrap();
        assert_eq!(found, [limit("Week", 23.0, Some(1798912800)), limit("Opus week", 4.0, None)]);
        let old = json!({"type": "control_response", "response":
            {"subtype": "error", "error": "Unsupported"}});
        assert_eq!(claude(&old), Some(Err("Unsupported".into())));

        assert_eq!(codex(&json!({"id": 1, "result": {}})), None);
        let one = |used, minutes| {
            json!({"usedPercent": used, "windowDurationMins": minutes,
            "resetsAt": 5})
        };
        let said = json!({"id": 2, "result": {"rateLimits":
            {"primary": one(4, 300), "secondary": one(6, 10080)}}});
        assert_eq!(
            codex(&said).unwrap().unwrap(),
            [limit("5 h", 4.0, Some(5)), limit("Week", 6.0, Some(5))]
        );
        let out = json!({"id": 2, "error": {"message": "not signed in"}});
        assert_eq!(codex(&out), Some(Err("not signed in".into())));
    }
}
