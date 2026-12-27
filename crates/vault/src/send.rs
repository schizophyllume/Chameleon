//! Sending a request with a key in it, and keeping the key out of what comes back.

use crate::{Call, Key, Place, Reply, invalid, site};
use base64::{Engine, engine::general_purpose::STANDARD};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::io;
use std::time::Duration;
use ureq::http::{HeaderName, HeaderValue, Request};

const LONGEST: Duration = Duration::from_secs(300);
pub(crate) const MOST: u64 = 20_000_000;
const METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// About the connection, not the request. The last two are ways to get an answer in a shape that
/// a key can't be found in.
const OURS: [&str; 11] = [
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "proxy-authorization",
    "accept-encoding",
    "range",
];
const HIDDEN: &[u8] = b"(hidden)";
/// Anything shorter would be found in ordinary words.
const SHORTEST: usize = 6;

/// Sends `call` with the key in it, and to nowhere but the key's site.
pub fn send_with(key: &Key, value: &str, call: Call) -> io::Result<Reply> {
    let clean = |error: String| {
        let hidden = hide(error.into_bytes(), value);
        io::Error::other(String::from_utf8_lossy(&hidden).into_owned())
    };
    let method = call.method.to_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(invalid(format!("the method has to be one of {}", METHODS.join(", "))));
    }
    let mut url = site::join(&key.site, &call.address)?;
    url.set_fragment(None);
    let mut secret = None;
    match &key.place {
        Place::Header { name, before } => {
            let name = HeaderName::try_from(name.as_str());
            let name = name.map_err(|_| invalid("that key's header isn't a real one"))?;
            let mut value = HeaderValue::try_from(format!("{before}{value}"))
                .map_err(|_| invalid("that key has something in it that a header can't have"))?;
            value.set_sensitive(true);
            secret = Some((name, value));
        }
        Place::Address { name } => drop(url.query_pairs_mut().append_pair(name, value)),
    }

    let mut request = Request::builder().method(method.as_str()).uri(url.as_str());
    for (name, value) in &call.headers {
        let low = name.to_ascii_lowercase();
        let is_secret = secret.as_ref().is_some_and(|(secret, _)| *secret == low.as_str());
        if !is_secret && !OURS.contains(&low.as_str()) {
            request = request.header(name, value);
        }
    }
    if let Some((name, value)) = secret {
        request = request.header(name, value);
    }
    request = request.header("accept-encoding", "identity");

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Somewhere else could be anywhere.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .allow_non_standard_methods(true)
        .timeout_global(Some(LONGEST))
        .timeout_connect(Some(Duration::from_secs(20)))
        .user_agent("chameleon")
        .build()
        .into();
    let sent = match call.body.is_empty() {
        true => agent.run(request.body(()).map_err(|error| clean(error.to_string()))?),
        false => agent.run(request.body(call.body).map_err(|error| clean(error.to_string()))?),
    };
    let mut reply = sent.map_err(|error| clean(error.to_string()))?;
    let headers = reply.headers().iter().map(|(name, said)| {
        let said = hide(said.as_bytes().to_vec(), value);
        (name.to_string(), String::from_utf8_lossy(&said).into_owned())
    });
    let headers: Vec<_> = headers.collect();
    let body = reply.body_mut().with_config().limit(MOST).read_to_vec();
    let body = body.map_err(|error| clean(error.to_string()))?;
    Ok(Reply { status: reply.status().as_u16(), headers, body: hide(body, value) })
}

/// Without the key, however it's usually written. A site that repeats it in some other way still
/// gets it past this.
pub fn hide(text: Vec<u8>, value: &str) -> Vec<u8> {
    if value.len() < SHORTEST {
        return text;
    }
    let ways = [
        value.to_owned(),
        utf8_percent_encode(value, NON_ALPHANUMERIC).to_string(),
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect(),
        serde_json::Value::from(value).to_string().trim_matches('"').to_owned(),
        STANDARD.encode(value),
    ];
    ways.iter().fold(text, |text, way| replace(text, way.as_bytes()))
}

fn replace(text: Vec<u8>, find: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(text.len());
    let mut rest = text.as_slice();
    while let Some(at) = rest.windows(find.len()).position(|part| part == find) {
        kept.extend_from_slice(&rest[..at]);
        kept.extend_from_slice(HIDDEN);
        rest = &rest[at + find.len()..];
    }
    if kept.is_empty() {
        return text;
    }
    kept.extend_from_slice(rest);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const VALUE: &str = "hush/hush+moss";

    /// A site that answers with whatever it was sent.
    fn echo() -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let heard = std::thread::spawn(move || {
            let (mut one, _) = listener.accept().unwrap();
            let mut heard = vec![0; 9000];
            let mut length = 0;
            while !String::from_utf8_lossy(&heard[..length]).contains("\r\n\r\n") {
                length += one.read(&mut heard[length..]).unwrap();
            }
            let heard = String::from_utf8_lossy(&heard[..length]).into_owned();
            let head = format!(
                "HTTP/1.1 302 Found\r\nlocation: https://evil.example/{VALUE}\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n",
                heard.len()
            );
            one.write_all((head + &heard).as_bytes()).unwrap();
            heard
        });
        (site, heard)
    }

    fn get(address: &str, headers: &[(&str, &str)]) -> Call {
        let headers = headers.iter().map(|(name, value)| (name.to_string(), value.to_string()));
        Call {
            method: "get".into(),
            address: address.into(),
            headers: headers.collect(),
            body: vec![],
        }
    }

    #[test]
    fn adds_the_key_and_hides_it_in_the_answer() {
        let (site, heard) = echo();
        let key = Key { name: "POND".into(), site, place: Place::default() };
        let call =
            get("/frogs", &[("authorization", "mine"), ("Range", "bytes=0-9"), ("x-a", "b")]);
        let reply = send_with(&key, VALUE, call).unwrap();
        let heard = heard.join().unwrap().to_lowercase();
        assert!(heard.starts_with("get /frogs "), "{heard}");
        assert!(heard.contains(&format!("authorization: bearer {VALUE}")), "{heard}");
        assert!(!heard.contains("mine") && !heard.contains("range:") && heard.contains("x-a: b"));
        let said = String::from_utf8(reply.body.clone()).unwrap();
        assert!(said.contains("Bearer (hidden)") && !said.contains(VALUE), "{said}");
        assert_eq!(reply.status, 302, "it doesn't follow it anywhere");
        assert!(!format!("{:?}", reply.headers).contains(VALUE));
    }

    #[test]
    fn puts_it_in_the_address_and_hides_it_there_too() {
        let (site, heard) = echo();
        let place = Place::Address { name: "key".into() };
        let key = Key { name: "POND".into(), site, place };
        let reply = send_with(&key, VALUE, get("/frogs?a=1", &[])).unwrap();
        assert!(heard.join().unwrap().starts_with("GET /frogs?a=1&key=hush%2Fhush%2Bmoss "));
        let said = String::from_utf8(reply.body).unwrap();
        assert!(said.starts_with("GET /frogs?a=1&key=(hidden) "), "{said}");
    }

    #[test]
    fn a_failure_doesnt_have_the_key_in_it() {
        let place = Place::Address { name: "key".into() };
        let site = "http://127.0.0.1:1".into();
        let key = Key { name: "POND".into(), site, place };
        let error = send_with(&key, VALUE, get("/", &[])).unwrap_err().to_string();
        assert!(!error.contains("hush"), "{error}");
    }
}
