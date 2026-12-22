//! The Network add-on: general tools for anything on the user's local network. What each kind of
//! device speaks is in skills/devices/SKILL.md, so a new one only needs words.

mod find;
mod send;

use serde_json::{Map, Value, json};
use std::io::{self, BufRead, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

/// An MCP server over stdin and stdout, until there's nothing more to read.
pub fn run() -> io::Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(request) = serde_json::from_str::<Value>(&line?) else { continue };
        if let Some(answer) = answer(&request) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn answer(request: &Value) -> Option<Value> {
    // Notifications have no ID and need no answer.
    let id = request.get("id")?;
    let params = &request["params"];
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => json!({"protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "network", "version": env!("CARGO_PKG_VERSION")}}),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let called = call(params["name"].as_str().unwrap_or_default(), &params["arguments"]);
            let failed = called.is_err();
            let text = called.unwrap_or_else(|error| error.to_string());
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        method => {
            return Some(json!({"jsonrpc": "2.0", "id": id, "error":
                {"code": -32601, "message": format!("no method called {method}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tools() -> Value {
    let tool = |name: &str, about: &str, required: &[&str], properties: Value| {
        json!({"name": name, "description": about, "inputSchema":
            {"type": "object", "properties": properties, "required": required}})
    };
    let text = |about: &str| json!({"type": "string", "description": about});
    json!([
        tool(
            "find_devices",
            "Look for devices on the user's local network. Takes about 6 seconds.",
            &[],
            json!({})
        ),
        tool(
            "send_http",
            "Make a web request to a device on the local network.",
            &["address"],
            json!({
                "address": text("Such as http://192.168.1.40/json/state"),
                "method": {"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"],
                    "description": "GET if you leave it out"},
                "body": text("What to send. JSON unless a header says otherwise."),
                "headers": {"type": "object", "additionalProperties": {"type": "string"}}
            })
        ),
        tool(
            "send_message",
            "Send a raw udp or tcp message to a device on the local network, and see what it \
             answers.",
            &["address", "protocol"],
            json!({
                "address": text("With the port, such as 192.168.1.40:4003"),
                "protocol": {"type": "string", "enum": ["udp", "tcp"]},
                "text": text("What to send"),
                "hex": text("What to send if it isn't text, such as 0a ff 10"),
                "listen_port": {"type": "integer",
                    "description": "For udp, if it answers to a certain port"},
                "wait_seconds": {"type": "integer",
                    "description": "How long to wait for answers: 2 if you leave it out, 30 at most"}
            })
        ),
        tool(
            "wake_computer",
            "Turn on a computer on the local network that has Wake-on-LAN on.",
            &["mac"],
            json!({"mac": text("Its network card's address, such as aa:bb:cc:dd:ee:ff")})
        ),
    ])
}

fn call(name: &str, arguments: &Value) -> io::Result<String> {
    let optional = |key: &str| arguments[key].as_str().filter(|value| !value.is_empty());
    let required =
        |key: &str| optional(key).ok_or_else(|| invalid(format!("\"{key}\" is missing")));
    match name {
        "find_devices" => find::devices(),
        "send_http" => {
            let nothing = Map::new();
            let headers = arguments["headers"].as_object().unwrap_or(&nothing);
            let method = optional("method").unwrap_or("GET");
            send::http(method, required("address")?, headers, optional("body"))
        }
        "send_message" => {
            let message = match (optional("text"), optional("hex")) {
                (Some(text), None) => text.as_bytes().to_vec(),
                (None, Some(hex)) => send::from_hex(hex)?,
                _ => return Err(invalid("give either \"text\" or \"hex\"")),
            };
            let port = arguments["listen_port"].as_u64().unwrap_or(0);
            let port = u16::try_from(port).map_err(|_| invalid("there's no such port"))?;
            let wait = arguments["wait_seconds"].as_u64().unwrap_or(2).min(30);
            let address = required("address")?;
            match required("protocol")? {
                "udp" => send::udp(near(address, true)?, &message, port, wait),
                "tcp" => send::tcp(near(address, false)?, &message, wait),
                _ => Err(invalid("the protocol is udp or tcp")),
            }
        }
        "wake_computer" => send::wake(required("mac")?),
        _ => Err(invalid(format!("there's no tool called {name}"))),
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Whether it's on the local network. Not this computer itself, where programs that trust
/// anything local could be listening.
fn is_near(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_near(v4.into()),
            None => v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

/// Addresses that reach everything on the local network at once, and nothing past the router.
fn is_everyone(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [first, second, third, _] = v4.octets();
            v4.is_broadcast() || first == 239 || (first, second, third) == (224, 0, 0)
        }
        IpAddr::V6(_) => false,
    }
}

/// Looks a device up. What's used afterwards is the address this checked, so a name can't lead
/// somewhere else the second time.
fn near(address: &str, everyone: bool) -> io::Result<SocketAddr> {
    let found: Vec<_> = address
        .to_socket_addrs()
        .map_err(|error| invalid(format!("{address} can't be found: {error}")))?
        .collect();
    let mut found = found.into_iter();
    found
        .find(|one| is_near(one.ip()) || (everyone && is_everyone(one.ip())))
        .ok_or_else(|| invalid(format!("{address} isn't on the local network")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reaches_the_local_network() {
        for inside in ["192.168.1.4:80", "10.0.0.9:1", "172.20.1.1:1", "[fe80::1]:80"] {
            assert!(near(inside, false).is_ok(), "{inside}");
        }
        for outside in [
            "1.1.1.1:80",
            "127.0.0.1:80",
            "[::1]:80",
            "[::ffff:127.0.0.1]:80",
            "0.0.0.0:80",
            "172.32.0.1:80",
            "[2606:4700::1]:80",
            "239.255.255.250:1900",
        ] {
            assert!(near(outside, false).is_err(), "{outside}");
        }
        assert!(near("239.255.255.250:1900", true).is_ok());
        assert!(near("230.0.0.1:1900", true).is_err());
    }

    #[test]
    fn answers_like_an_mcp_server() {
        let ask = |method: &str, params: Value| {
            answer(&json!({"id": 1, "method": method, "params": params})).unwrap()
        };
        assert_eq!(answer(&json!({"method": "notifications/initialized"})), None);
        let tools = ask("tools/list", json!({}));
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 4);
        let outside = json!({"name": "send_http", "arguments": {"address": "http://1.1.1.1/"}});
        let refused = ask("tools/call", outside);
        assert_eq!(refused["result"]["isError"], true);
        let said = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(said.contains("isn't on the local network"), "{said}");
    }
}
