//! Signing in to X, and staying signed in. X's logins last two hours, and each one can be
//! swapped once for the next.

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use chameleon_addon::{invalid, say};
use chameleon_core::profile::Home;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ureq::http::{Request, header};

const PORT: u16 = 47321;
const CALLBACK: &str = "http://127.0.0.1:47321/";
const SCOPES: &str = "tweet.read tweet.write users.read offline.access";
/// Swaps it this long before it runs out, in seconds.
const EARLY: u64 = 300;

/// What's in the keyring.
#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    client: String,
    pub access: String,
    refresh: String,
    /// When `access` runs out.
    until: u64,
    pub id: String,
    pub name: String,
}

pub struct X {
    base: String,
    agent: ureq::Agent,
}

impl X {
    pub fn new(base: &str) -> X {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
        X { base: base.into(), agent }
    }

    /// `path` starts with `/2/`.
    pub fn ask(
        &self,
        access: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> io::Result<Value> {
        let request = Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header(header::AUTHORIZATION, format!("Bearer {access}"))
            .header(header::CONTENT_TYPE, "application/json");
        let body = body.map(Value::to_string).unwrap_or_default();
        self.run(request.body(body).map_err(io::Error::other)?)
    }

    fn tokens(&self, client: &str, form: &[(&str, &str)]) -> io::Result<Value> {
        let client = [("client_id", client)];
        let form: Vec<_> =
            form.iter().chain(&client).map(|(k, v)| format!("{k}={}", encoded(v))).collect();
        let request = Request::builder()
            .method("POST")
            .uri(format!("{}/2/oauth2/token", self.base))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.run(request.body(form.join("&")).map_err(io::Error::other)?)
    }

    fn run(&self, request: Request<String>) -> io::Result<Value> {
        let mut response = self.agent.run(request).map_err(io::Error::other)?;
        let status = response.status().as_u16();
        let mut said = String::new();
        response.body_mut().as_reader().read_to_string(&mut said)?;
        let said: Value = serde_json::from_str(&said).unwrap_or_default();
        let why = ["detail", "error_description", "title", "error"];
        let why = why.iter().find_map(|key| said[key].as_str());
        let why = said["errors"][0]["message"].as_str().or(why).unwrap_or("no reason given");
        match status {
            // X can also say yes and put what went wrong in `errors`.
            200..300 if said["data"].is_null() && said["errors"].is_array() => {
                Err(io::Error::other(format!("X said no: {why}")))
            }
            200..300 => Ok(said),
            401 => Err(invalid(format!("X doesn't accept the login: {why}"))),
            402 => Err(invalid(format!("X wants to be paid first: {why}"))),
            429 => Err(io::Error::other("X says that's too much for now. Try again later")),
            _ => Err(io::Error::other(format!("X said no ({status}): {why}"))),
        }
    }
}

/// The account that's saved, with a login that works. Everything that uses it does it through
/// here, one at a time, because swapping a login ends the old one.
pub fn current(x: &X, data: &Path) -> io::Result<Account> {
    let lock = File::create(data.join("login.lock"))?;
    lock.lock()?;
    let agent = std::env::var("CHAMELEON_AGENT").unwrap_or_default();
    let answers = Home::find()?.open(&agent)?.answers("x");
    let saved = answers.get("account").ok_or_else(|| invalid("nobody is signed in to X"))?;
    let account: Account = serde_json::from_str(&saved.read()?)?;
    if now() + EARLY < account.until {
        return Ok(account);
    }
    let new = renewed(x, &account)?;
    saved.renew(&serde_json::to_string(&new)?)?;
    Ok(new)
}

fn renewed(x: &X, old: &Account) -> io::Result<Account> {
    let form = [("grant_type", "refresh_token"), ("refresh_token", old.refresh.as_str())];
    let given = x.tokens(&old.client, &form).map_err(|error| {
        io::Error::new(error.kind(), format!("{error}. Sign in again in Add-ons and skills"))
    })?;
    let mut new = old.clone();
    new.take(&given)?;
    Ok(new)
}

impl Account {
    fn take(&mut self, given: &Value) -> io::Result<()> {
        let text = |key: &str| given[key].as_str().map(String::from);
        self.access = text("access_token").ok_or_else(|| invalid("X didn't give a login"))?;
        // It can keep the old one.
        self.refresh = text("refresh_token").unwrap_or(std::mem::take(&mut self.refresh));
        self.until = now() + given["expires_in"].as_u64().unwrap_or(7200);
        Ok(())
    }
}

/// Sends the user to X in their browser and waits for them to come back.
pub fn sign_in(x: &X, site: &str, client: &str) -> io::Result<Account> {
    let listener = TcpListener::bind(("127.0.0.1", PORT)).map_err(|error| {
        io::Error::new(error.kind(), format!("something else is using port {PORT}: {error}"))
    })?;
    let (state, verifier) = (random()?, random()?);
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let parts = [
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", CALLBACK),
        ("scope", SCOPES),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    let parts: Vec<_> = parts.iter().map(|(k, v)| format!("{k}={}", encoded(v))).collect();
    say(&json!({"open": format!("{site}/i/oauth2/authorize?{}", parts.join("&"))}))?;
    let code = wait_for_code(&listener, &state)?;
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", CALLBACK),
        ("code_verifier", &verifier),
    ];
    let mut account = Account {
        client: client.into(),
        access: String::new(),
        refresh: String::new(),
        until: 0,
        id: String::new(),
        name: String::new(),
    };
    account.take(&x.tokens(client, &form)?)?;
    let me = x.ask(&account.access, "GET", "/2/users/me", None)?;
    let text = |key: &str| me["data"][key].as_str().unwrap_or_default().to_owned();
    (account.id, account.name) = (text("id"), text("username"));
    Ok(account)
}

fn wait_for_code(listener: &TcpListener, state: &str) -> io::Result<String> {
    loop {
        let (mut stream, _) = listener.accept()?;
        // Browsers open spare connections that never say anything.
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut line = String::new();
        if BufReader::new(&stream).take(8000).read_line(&mut line).is_err() {
            continue;
        }
        let found = answer(&line, state);
        let words = match &found {
            Some(Ok(_)) => "Signed in. You can close this.",
            Some(Err(_)) => "That didn't work. Chameleon says why.",
            None => "",
        };
        let status = if found.is_some() { "200 OK" } else { "404 Not Found" };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{words}",
            words.len()
        );
        if let Some(found) = found {
            return found;
        }
    }
}

/// The code in the first line of a request from X. None if the request is something else, such
/// as the browser wanting an icon, or a page that's guessing.
fn answer(line: &str, state: &str) -> Option<io::Result<String>> {
    let query = line.strip_prefix("GET /?")?.split(' ').next()?;
    let value = |key: &str| {
        query.split('&').filter_map(|part| part.split_once('=')).find(|one| one.0 == key)
    };
    if value("state")?.1 != state {
        return None;
    }
    match (value("code"), value("error")) {
        // X's codes are plain enough to need no decoding, apart from this.
        (Some((_, code)), _) => Some(Ok(code.replace("%3D", "="))),
        (_, Some(_)) => Some(Err(invalid("X says it wasn't allowed"))),
        _ => None,
    }
}

fn random() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

pub fn encoded(text: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    let one = |byte| match plain(byte) {
        true => char::from(byte).to_string(),
        false => format!("%{byte:02X}"),
    };
    text.bytes().map(one).collect()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_takes_its_own_answer() {
        let code = |line: &str| answer(line, "s1").map(|found| found.ok());
        assert_eq!(code("GET /?state=s1&code=abc HTTP/1.1"), Some(Some("abc".into())));
        assert_eq!(code("GET /?error=access_denied&state=s1 HTTP/1.1"), Some(None));
        assert_eq!(code("GET /?state=other&code=abc HTTP/1.1"), None);
        assert_eq!(code("GET /favicon.ico HTTP/1.1"), None);
        assert_eq!(encoded("a b&é"), "a%20b%26%C3%A9");
        assert!(random().unwrap().len() >= 43, "X needs at least this many");
    }
}
