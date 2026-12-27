//! Discord's web API.

use chameleon_addon::invalid;
use serde_json::{Value, json};
use std::io::{self, Read};
use std::thread::sleep;
use std::time::Duration;
use ureq::http::{Request, header};

/// The longest message Discord takes, in characters.
const LONGEST: usize = 2000;
const TRIES: u32 = 4;

pub struct Api {
    base: String,
    pub token: String,
    agent: ureq::Agent,
}

/// A file to send with a message.
pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl Api {
    pub fn new(base: &str, token: &str) -> Api {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
        Api { base: base.into(), token: token.trim().into(), agent }
    }

    pub fn get(&self, path: &str) -> io::Result<Value> {
        self.ask("GET", path, "", &[])
    }

    pub fn put(&self, path: &str) -> io::Result<Value> {
        self.ask("PUT", path, "", &[])
    }

    pub fn post(&self, path: &str, body: &Value) -> io::Result<Value> {
        self.ask("POST", path, "application/json", body.to_string().as_bytes())
    }

    pub fn delete(&self, path: &str) -> io::Result<Value> {
        self.ask("DELETE", path, "", &[])
    }

    /// Changes what a message says.
    pub fn edit(&self, path: &str, text: &str) -> io::Result<Value> {
        if text.chars().count() > LONGEST {
            return Err(invalid(format!("Discord only takes {LONGEST} characters in one message")));
        }
        self.patch(path, &said(text))
    }

    pub fn patch(&self, path: &str, body: &Value) -> io::Result<Value> {
        self.ask("PATCH", path, "application/json", body.to_string().as_bytes())
    }

    /// Sends a message, in as many pieces as it takes. Returns the first one's ID.
    pub fn send(
        &self,
        channel: &str,
        text: &str,
        reply_to: Option<&str>,
        file: Option<File>,
    ) -> io::Result<String> {
        let path = format!("/channels/{}/messages", id(channel)?);
        let mut first = None;
        let mut file = file;
        let pieces = pieces(text);
        let count = pieces.len();
        for (at, piece) in pieces.into_iter().enumerate() {
            let mut message = said(piece);
            if let Some(reply_to) = reply_to.filter(|_| at == 0) {
                message["message_reference"] = json!({"message_id": id(reply_to)?});
            }
            let sent = match file.take_if(|_| at + 1 == count) {
                Some(file) => {
                    let (kind, body) = form(&message, &file);
                    self.ask("POST", &path, &kind, &body)?
                }
                None => self.post(&path, &message)?,
            };
            first.get_or_insert(sent["id"].as_str().unwrap_or_default().to_owned());
        }
        first.ok_or_else(|| invalid("there's nothing to send"))
    }

    fn ask(&self, method: &str, path: &str, kind: &str, body: &[u8]) -> io::Result<Value> {
        for _ in 0..TRIES {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("{}{path}", self.base))
                .header(header::AUTHORIZATION, format!("Bot {}", self.token))
                // Discord turns away anything that doesn't look like this.
                .header(
                    header::USER_AGENT,
                    concat!("DiscordBot (chameleon, ", env!("CARGO_PKG_VERSION"), ")"),
                );
            if !kind.is_empty() {
                request = request.header(header::CONTENT_TYPE, kind);
            }
            let request = request.body(body).map_err(io::Error::other)?;
            let mut response = self.agent.run(request).map_err(io::Error::other)?;
            let status = response.status().as_u16();
            let mut said = String::new();
            response.body_mut().as_reader().read_to_string(&mut said)?;
            let said: Value = serde_json::from_str(&said).unwrap_or_default();
            let why = said["message"].as_str().unwrap_or("no reason given");
            match status {
                200..300 => return Ok(said),
                429 => {
                    let wait = said["retry_after"].as_f64().unwrap_or(1.0).clamp(0.1, 60.0);
                    sleep(Duration::from_secs_f64(wait));
                }
                401 => return Err(invalid("Discord doesn't accept that bot token")),
                403 => return Err(invalid(format!("Discord doesn't let them do that: {why}"))),
                404 => return Err(invalid(format!("Discord can't find that: {why}"))),
                500.. => sleep(Duration::from_secs(2)),
                _ => return Err(invalid(format!("Discord said no: {why} {}", said["errors"]))),
            }
        }
        Err(io::Error::other("Discord is too busy. Try again later"))
    }

    pub fn download(&self, url: &str, most: u64) -> io::Result<Vec<u8>> {
        let mut response = self.agent.get(url).call().map_err(io::Error::other)?;
        let mut bytes = vec![];
        response.body_mut().as_reader().take(most).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// Never mentions everyone at once, whatever the text says.
fn said(text: &str) -> Value {
    json!({"content": text, "allowed_mentions": {"parse": ["users"], "replied_user": true}})
}

/// Discord's IDs are only digits, so nothing else can get into a path.
pub fn id(text: &str) -> io::Result<&str> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    digits.then_some(text).ok_or_else(|| invalid(format!("\"{text}\" isn't an ID")))
}

/// Cuts text up where a line or a word ends.
fn pieces(text: &str) -> Vec<&str> {
    let mut rest = text.trim();
    let mut pieces = vec![];
    while let Some((end, _)) = rest.char_indices().nth(LONGEST) {
        let part = &rest[..end];
        let cut = part.rfind('\n').or_else(|| part.rfind(' ')).filter(|cut| *cut > 0);
        let (piece, more) = rest.split_at(cut.unwrap_or(end));
        pieces.push(piece.trim_end());
        rest = more.trim_start();
    }
    // A file can go without any words.
    if !rest.is_empty() || pieces.is_empty() {
        pieces.push(rest);
    }
    pieces
}

/// A message with a file, as a web form.
fn form(message: &Value, file: &File) -> (String, Vec<u8>) {
    let mut line = "chameleon".to_owned();
    while file.bytes.windows(line.len()).any(|part| part == line.as_bytes()) {
        line.push('-');
    }
    let name = file.name.replace(['"', '\r', '\n', '\\'], "_");
    let mut body = format!(
        "--{line}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\
         Content-Type: application/json\r\n\r\n{message}\r\n\
         --{line}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend(&file.bytes);
    body.extend(format!("\r\n--{line}--\r\n").bytes());
    (format!("multipart/form-data; boundary={line}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_long_messages_between_words() {
        assert_eq!(pieces(" hi "), ["hi"]);
        assert_eq!(pieces(""), [""]);
        let long = format!("{}\n{}", "bee ".repeat(400).trim(), "é".repeat(2500));
        let cut = pieces(&long);
        assert_eq!(cut.len(), 3);
        assert!(cut.iter().all(|piece| piece.chars().count() <= LONGEST));
        assert_eq!(cut[0], "bee ".repeat(400).trim());
        assert_eq!(cut[1].chars().count() + cut[2].chars().count(), 2500);
    }

    #[test]
    fn a_form_never_ends_inside_the_file() {
        let file = File { name: "a\"b.png".into(), bytes: b"--chameleon--".to_vec() };
        let (kind, body) = form(&json!({"content": "x"}), &file);
        assert_eq!(kind, "multipart/form-data; boundary=chameleon---");
        let body = String::from_utf8(body).unwrap();
        assert!(
            body.contains("filename=\"a_b.png\"") && body.ends_with("\r\n--chameleon-----\r\n")
        );
    }
}
