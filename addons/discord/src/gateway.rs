//! Listening to Discord, over a connection that stays open.

use crate::api::Api;
use chameleon_addon::invalid;
use serde_json::{Value, json};
use std::io::{self, ErrorKind};
use std::net::TcpStream;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, Message, WebSocket};

const GUILDS: u64 = 1;
const GUILD_MESSAGES: u64 = 1 << 9;
const GUILD_REACTIONS: u64 = 1 << 10;
const DIRECT_MESSAGES: u64 = 1 << 12;
const DIRECT_REACTIONS: u64 = 1 << 13;
const MESSAGE_CONTENT: u64 = 1 << 15;

const LONGEST_WAIT: Duration = Duration::from_secs(120);
/// How often to look up from listening, to see if it's time for a heartbeat.
const LOOK: Duration = Duration::from_millis(500);

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// What it takes to carry on after losing the connection, without missing anything.
#[derive(Default)]
struct Session {
    id: String,
    url: String,
    last: Option<u64>,
}

/// Calls `heard` for everything that happens, for as long as Discord lets it.
pub fn listen(api: &Api, reads_all: bool, mut heard: impl FnMut(&str, &Value)) -> io::Result<()> {
    let mut session = Session::default();
    let mut wait = Duration::from_secs(1);
    loop {
        let began = Instant::now();
        let error = match connect(api, reads_all, &mut session, &mut heard) {
            Err(error) if error.kind() == ErrorKind::InvalidInput => return Err(error),
            Err(error) => error.to_string(),
            Ok(()) => "Discord asked to connect again".into(),
        };
        eprintln!("{error}");
        if began.elapsed() > Duration::from_secs(60) {
            wait = Duration::from_secs(1);
        }
        sleep(wait);
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// One connection. An `InvalidInput` error is one that trying again won't fix.
fn connect(
    api: &Api,
    reads_all: bool,
    session: &mut Session,
    heard: &mut impl FnMut(&str, &Value),
) -> io::Result<()> {
    let url = match session.url.is_empty() {
        true => api.get("/gateway/bot")?["url"].as_str().unwrap_or_default().to_owned(),
        false => session.url.clone(),
    };
    let (mut socket, _) =
        tungstenite::connect(format!("{url}/?v=10&encoding=json")).map_err(io::Error::other)?;
    stream(&socket)?.set_read_timeout(Some(LOOK))?;
    let mut every = Duration::from_secs(40);
    let mut next = Instant::now() + every;
    let mut answered = true;
    loop {
        if Instant::now() >= next {
            if !answered {
                return Err(io::Error::other("Discord went quiet"));
            }
            send(&mut socket, &json!({"op": 1, "d": session.last}))?;
            (answered, next) = (false, Instant::now() + every);
        }
        let text = match socket.read() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(frame)) => {
                let code = frame.map(|frame| u16::from(frame.code));
                // It can't be carried on.
                if matches!(code, Some(4007 | 4009)) {
                    *session = Session::default();
                }
                return Err(closed(code));
            }
            Ok(_) => continue,
            Err(Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(error) => return Err(io::Error::other(error)),
        };
        let Ok(message) = serde_json::from_str::<Value>(&text) else { continue };
        let data = &message["d"];
        session.last = message["s"].as_u64().or(session.last);
        match message["op"].as_u64() {
            Some(0) => {
                let what = message["t"].as_str().unwrap_or_default();
                if what == "READY" {
                    let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
                    (session.id, session.url) = (text("session_id"), text("resume_gateway_url"));
                }
                heard(what, data);
            }
            Some(1) => {
                send(&mut socket, &json!({"op": 1, "d": session.last}))?;
                (answered, next) = (false, Instant::now() + every);
            }
            Some(7) => return Ok(()),
            Some(9) => {
                if data != true {
                    *session = Session::default();
                }
                return Err(io::Error::other("Discord ended the session"));
            }
            Some(10) => {
                every = Duration::from_millis(data["heartbeat_interval"].as_u64().unwrap_or(40000));
                // Discord wants the first one at a random time.
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                next = Instant::now() + every.mul_f64(f64::from(now.subsec_micros()) / 1e6);
                send(&mut socket, &hello(api, reads_all, session))?;
            }
            Some(11) => answered = true,
            _ => {}
        }
    }
}

fn hello(api: &Api, reads_all: bool, session: &Session) -> Value {
    if !session.id.is_empty() {
        return json!({"op": 6, "d":
            {"token": api.token, "session_id": session.id, "seq": session.last}});
    }
    let intents = GUILDS | GUILD_MESSAGES | GUILD_REACTIONS | DIRECT_MESSAGES | DIRECT_REACTIONS;
    json!({"op": 2, "d": {
        "token": api.token,
        "intents": if reads_all { intents | MESSAGE_CONTENT } else { intents },
        "properties": {"os": std::env::consts::OS, "browser": "chameleon", "device": "chameleon"},
    }})
}

fn closed(code: Option<u16>) -> io::Error {
    match code {
        Some(4004) => invalid("Discord doesn't accept the bot token any more"),
        Some(code @ (4010..=4014)) => invalid(format!("Discord won't connect them ({code})")),
        code => io::Error::other(format!("Discord closed the connection ({code:?})")),
    }
}

fn send(socket: &mut Socket, message: &Value) -> io::Result<()> {
    socket.send(message.to_string().into()).map_err(io::Error::other)
}

fn stream(socket: &Socket) -> io::Result<&TcpStream> {
    match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => Ok(stream),
        MaybeTlsStream::Rustls(stream) => Ok(stream.get_ref()),
        _ => Err(io::Error::other("that isn't a connection it knows")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "connects to Discord"]
    fn reaches_discord() {
        let api = Api::new("https://discord.com/api/v10", "not.a.token");
        assert!(api.get("/users/@me").unwrap_err().to_string().contains("doesn't accept"));
        // Far enough to be turned away for the token, over the real connection.
        let mut session = Session { url: "wss://gateway.discord.gg".into(), ..Session::default() };
        let error = connect(&api, false, &mut session, &mut |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("bot token"), "{error}");
    }
}
