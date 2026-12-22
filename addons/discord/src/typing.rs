//! "Moth is typing...", for as long as a reply takes.

use crate::api::Api;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// Discord forgets after 10 seconds.
const AGAIN: Duration = Duration::from_secs(8);

/// Gets each channel, and whether they're typing there now.
pub fn show(api: &Api, places: Receiver<(String, bool)>) {
    let mut typing = BTreeSet::new();
    let show = |channel: &String| {
        let shown = api.post(&format!("/channels/{channel}/typing"), &json!({}));
        if let Err(error) = &shown {
            eprintln!("couldn't show that they're typing: {error}");
        }
        shown.is_ok()
    };
    loop {
        match places.recv_timeout(AGAIN) {
            Ok((channel, true)) => {
                if show(&channel) {
                    typing.insert(channel);
                }
            }
            Ok((channel, false)) => {
                typing.remove(&channel);
            }
            Err(RecvTimeoutError::Timeout) => typing.retain(show),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
