//! The models a user can choose from, for setup and for changing an agent's model, and how much of
//! their plan is used.

use crate::agent::find_pi;
use chameleon_core::profile::{EngineSettings, Home};
use chameleon_core::secrets;
use chameleon_engine::limits::{self, Limit};
use chameleon_engine::models::{self, Model};
use std::time::Duration;
use std::{fs, io};

pub async fn list(
    home: &Home,
    engine: EngineSettings,
    key: Option<String>,
) -> io::Result<Vec<Model>> {
    // Each question gets its own folder, so two at once can't mix up their settings.
    let folder = home.run().join(format!("models-{}", engine.kind()));
    fs::create_dir_all(&folder)?;
    match engine {
        EngineSettings::Claude { .. } => models::of_claude(&folder).await,
        EngineSettings::Codex { .. } => models::of_codex(&folder).await,
        EngineSettings::Antigravity {} => Ok(vec![]),
        EngineSettings::Provider { provider, .. } => {
            models::of_provider(&provider, &folder, |launch| find_pi(home, launch)).await
        }
        EngineSettings::Endpoint { url, .. } => {
            let ask = move || endpoint(&url, key);
            tokio::task::spawn_blocking(ask).await.map_err(io::Error::other)?
        }
    }
}

/// Empty for an engine that has none.
pub async fn limits(home: &Home, engine: EngineSettings) -> io::Result<Vec<Limit>> {
    let folder = home.run().join(format!("limits-{}", engine.kind()));
    fs::create_dir_all(&folder)?;
    match engine {
        EngineSettings::Claude { .. } => limits::of_claude(&folder).await,
        EngineSettings::Codex { .. } => limits::of_codex(&folder).await,
        _ => Ok(vec![]),
    }
}

fn endpoint(url: &str, key: Option<String>) -> io::Result<Vec<Model>> {
    // A keyring that doesn't work only matters if the server wants a key.
    let key = key.or_else(|| secrets::get(url).ok().flatten());
    let limit = Some(Duration::from_secs(10));
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(limit).build().into();
    let mut request = agent.get(format!("{}/models", url.trim_end_matches('/')));
    if let Some(key) = key {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let answer = request.call().and_then(|mut answer| answer.body_mut().read_json());
    let answer = answer.map_err(|error| io::Error::other(format!("{url} said: {error}")))?;
    Ok(models::of_endpoint(&answer))
}
