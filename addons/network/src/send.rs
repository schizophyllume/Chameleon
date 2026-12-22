//! Talking to one device.

use crate::{invalid, near};
use serde_json::{Map, Value};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};
use ureq::http::{Request, Uri, header};
use ureq::tls::TlsConfig;

const MOST: usize = 100_000;

pub fn http(
    method: &str,
    address: &str,
    headers: &Map<String, Value>,
    body: Option<&str>,
) -> io::Result<String> {
    let uri: Uri = address.parse().map_err(|_| invalid("that isn't a web address"))?;
    let usual = match uri.scheme_str() {
        Some("http") => 80,
        Some("https") => 443,
        _ => return Err(invalid("the address starts with http:// or https://")),
    };
    let host = uri.host().ok_or_else(|| invalid("that isn't a web address"))?;
    let port = uri.port_u16().unwrap_or(usual);
    let device = near(&format!("{host}:{port}"), false)?;
    let name = if port == usual { host.to_owned() } else { format!("{host}:{port}") };
    ask(method, &uri, device, &name, headers, body)
}

/// `device` is what `uri` was checked to be, and `name` is what it's called there.
fn ask(
    method: &str,
    uri: &Uri,
    device: SocketAddr,
    name: &str,
    headers: &Map<String, Value>,
    body: Option<&str>,
) -> io::Result<String> {
    let scheme = uri.scheme_str().unwrap_or("http");
    let path = uri.path_and_query().map_or("/", |path| path.as_str());
    let mut request = Request::builder()
        .method(method)
        .uri(format!("{scheme}://{device}{path}"))
        .header(header::HOST, name);
    let given = |wanted: &str| headers.keys().any(|key| key.eq_ignore_ascii_case(wanted));
    if body.is_some() && !given("content-type") {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    for (key, value) in headers.iter().filter(|(key, _)| !key.eq_ignore_ascii_case("host")) {
        let value = value.as_str().ok_or_else(|| invalid("headers have to be text"))?;
        request = request.header(key, value);
    }
    let request = request.body(body.unwrap_or_default().to_owned()).map_err(io::Error::other)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        // Either could lead out of the local network.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .allow_non_standard_methods(true)
        // Devices sign their own certificates, so there's nothing to check them against.
        .tls_config(TlsConfig::builder().disable_verification(true).build())
        .build()
        .into();
    let mut response = agent.run(request).map_err(io::Error::other)?;
    let mut said = format!("{}\n", response.status());
    if let Some(to) = response.headers().get(header::LOCATION) {
        said.push_str(&format!("it says to go to {}\n", to.to_str().unwrap_or("somewhere")));
    }
    let mut body = vec![];
    response.body_mut().as_reader().take(MOST as u64).read_to_end(&mut body)?;
    said.push_str(&readable(&body));
    if body.len() == MOST {
        said.push_str("\n(there's more)");
    }
    Ok(said)
}

pub fn udp(to: SocketAddr, message: &[u8], listen: u16, wait: u64) -> io::Result<String> {
    let any = if to.is_ipv4() { "0.0.0.0" } else { "::" };
    let socket = UdpSocket::bind((any, listen))
        .map_err(|error| io::Error::new(error.kind(), format!("port {listen}: {error}")))?;
    socket.set_broadcast(true)?;
    socket.send_to(message, to)?;
    let mut answers = vec![];
    hear(&socket, Duration::from_secs(wait), |from, answer| {
        answers.push(format!("{}: {}", from.ip(), readable(answer)));
    })?;
    if answers.is_empty() {
        return Ok("Sent. Nothing came back, which is usual for some devices.".into());
    }
    Ok(answers.join("\n"))
}

/// Everything that arrives until the time's up.
pub fn hear(
    socket: &UdpSocket,
    wait: Duration,
    mut heard: impl FnMut(SocketAddr, &[u8]),
) -> io::Result<()> {
    let end = Instant::now() + wait;
    let mut packet = [0; 9000];
    while let Some(left) = end.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) {
        socket.set_read_timeout(Some(left))?;
        match socket.recv_from(&mut packet) {
            Ok((length, from)) => heard(from, &packet[..length]),
            Err(error) if is_late(&error) => break,
            // Something it sent earlier was refused. Others can still answer.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn is_late(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

pub fn tcp(to: SocketAddr, message: &[u8], wait: u64) -> io::Result<String> {
    let mut stream = TcpStream::connect_timeout(&to, Duration::from_secs(5))?;
    stream.write_all(message)?;
    let end = Instant::now() + Duration::from_secs(wait);
    let (mut answer, mut part) = (vec![], [0; 4096]);
    while answer.len() < MOST
        && let Some(left) = end.checked_duration_since(Instant::now()).filter(|l| !l.is_zero())
    {
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut part) {
            Ok(0) => break,
            Ok(length) => answer.extend(&part[..length]),
            Err(error) if is_late(&error) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(if answer.is_empty() { "Sent. Nothing came back.".into() } else { readable(&answer) })
}

/// Six times ff, then its address 16 times.
pub fn wake(mac: &str) -> io::Result<String> {
    let mac = from_hex(&mac.replace([':', '-'], " "))?;
    if mac.len() != 6 {
        return Err(invalid("that isn't a network card's address"));
    }
    let message = [vec![0xff; 6], mac.repeat(16)].concat();
    for (own, _) in crate::find::networks()? {
        let socket = UdpSocket::bind((own, 0))?;
        socket.set_broadcast(true)?;
        socket.send_to(&message, ("255.255.255.255", 9))?;
    }
    Ok("Sent. It doesn't answer, so look for it in a minute.".into())
}

pub fn from_hex(text: &str) -> io::Result<Vec<u8>> {
    let digits: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let byte = |pair: &[char]| match pair {
        [a, b] => Some((a.to_digit(16)? * 16 + b.to_digit(16)?) as u8),
        _ => None,
    };
    let bytes: Option<Vec<u8>> = digits.chunks(2).map(byte).collect();
    bytes.ok_or_else(|| invalid("that isn't hex"))
}

fn readable(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => text.trim_end().into(),
        _ => {
            let shown = &bytes[..bytes.len().min(2000)];
            let hex: Vec<_> = shown.iter().map(|byte| format!("{byte:02x}")).collect();
            format!("({} bytes, in hex) {}", bytes.len(), hex.join(" "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn asks_a_device_and_never_follows_it_elsewhere() {
        let device = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = device.local_addr().unwrap();
        let bulb = thread::spawn(move || {
            let (mut stream, _) = device.accept().unwrap();
            let mut heard = [0; 2000];
            let length = stream.read(&mut heard).unwrap();
            let answer = "HTTP/1.1 302 Found\r\nLocation: http://1.1.1.1/\r\n\
                          Content-Length: 2\r\nConnection: close\r\n\r\nhi";
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8_lossy(&heard[..length]).into_owned()
        });
        let uri = "http://bulb.local/state?x=1".parse().unwrap();
        let headers = serde_json::json!({"X-Key": "moss"});
        let headers = headers.as_object().unwrap();
        let said = ask("PUT", &uri, address, "bulb.local", headers, Some("{}")).unwrap();
        assert!(said.starts_with("302") && said.contains("1.1.1.1") && said.ends_with("hi"));
        let heard = bulb.join().unwrap().to_lowercase();
        assert!(heard.starts_with("put /state?x=1"), "{heard}");
        assert!(heard.contains("host: bulb.local\r\n") && heard.contains("x-key: moss"), "{heard}");
        assert_eq!(heard.matches("host:").count(), 1, "{heard}");
    }

    #[test]
    fn hears_answers_to_raw_messages() {
        let device = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = device.local_addr().unwrap();
        thread::spawn(move || {
            let mut heard = [0; 100];
            let (length, from) = device.recv_from(&mut heard).unwrap();
            device.send_to(&heard[..length], from).unwrap();
        });
        assert_eq!(udp(address, b"pond", 0, 1).unwrap(), "127.0.0.1: pond");

        let device = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = device.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = device.accept().unwrap();
            stream.read_exact(&mut [0; 2]).unwrap();
            stream.write_all(&[0, 255]).unwrap();
        });
        let hex = from_hex("0a FF").unwrap();
        assert_eq!(tcp(address, &hex, 1).unwrap(), "(2 bytes, in hex) 00 ff");
        assert!(from_hex("abc").is_err() && from_hex("zz").is_err());
    }
}
