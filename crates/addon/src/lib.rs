//! What the add-ons that come with Chameleon share: the ways docs/addons.md says they talk to it.

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

/// An MCP server over stdin and stdout, until there's nothing more to read.
pub fn serve(
    name: &str,
    tools: Value,
    mut call: impl FnMut(&str, &Value) -> io::Result<String>,
) -> io::Result<()> {
    for line in io::stdin().lock().lines() {
        let Ok(request) = serde_json::from_str::<Value>(&line?) else { continue };
        if let Some(answer) = answer(&request, name, &tools, &mut call) {
            say(&answer)?;
        }
    }
    Ok(())
}

fn answer(
    request: &Value,
    name: &str,
    tools: &Value,
    call: &mut impl FnMut(&str, &Value) -> io::Result<String>,
) -> Option<Value> {
    // Notifications have no ID and need no answer.
    let id = request.get("id")?;
    let params = &request["params"];
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => json!({"protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": name, "version": env!("CARGO_PKG_VERSION")}}),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools}),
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

pub fn tool(name: &str, about: &str, required: &[&str], properties: Value) -> Value {
    json!({"name": name, "description": yours(about), "inputSchema":
        {"type": "object", "properties": properties, "required": required}})
}

pub fn text(about: &str) -> Value {
    json!({"type": "string", "description": yours(about)})
}

/// An argument, unless it's missing or empty.
pub fn optional<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments[key].as_str().filter(|value| !value.trim().is_empty())
}

pub fn required<'a>(arguments: &'a Value, key: &str) -> io::Result<&'a str> {
    optional(arguments, key).ok_or_else(|| invalid(format!("\"{key}\" is missing")))
}

/// Prints one line, for Chameleon to read right away.
pub fn say(value: &Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{value}")?;
    output.flush()
}

/// What the user answered, if they did.
pub fn setting(id: &str) -> Option<String> {
    let value = std::env::var(format!("SETTING_{}", id.to_uppercase())).ok()?;
    Some(value).filter(|value| !value.trim().is_empty())
}

/// What the user wants to be called when it isn't by name. Usually "user".
pub fn user() -> String {
    let word = std::env::var("CHAMELEON_USER_WORD").ok();
    word.filter(|word| !word.is_empty()).unwrap_or_else(|| "user".into())
}

/// Puts that into something about "the user".
fn yours(about: &str) -> String {
    about.replace("the user", &format!("the {}", user()))
}

/// Where this agent's data goes.
pub fn data() -> io::Result<PathBuf> {
    let data = std::env::var_os("CHAMELEON_DATA");
    data.map(PathBuf::from).ok_or_else(|| invalid("Chameleon runs this, as part of an add-on"))
}

pub fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_what_an_engine_asks() {
        let mut call = |name: &str, _: &Value| match name {
            "ring" => Ok("ding".into()),
            _ => Err(invalid("no")),
        };
        let mut ask =
            |request: Value| answer(&request, "bell", &json!([{"name": "ring"}]), &mut call);
        assert!(ask(json!({"method": "notifications/initialized"})).is_none());
        let tools = ask(json!({"id": 1, "method": "tools/list"})).unwrap();
        assert_eq!(tools["result"]["tools"][0]["name"], "ring");
        let mut called = |name: &str| {
            ask(json!({"id": 2, "method": "tools/call", "params": {"name": name}})).unwrap()
        };
        assert_eq!(called("ring")["result"]["content"][0]["text"], "ding");
        assert_eq!(called("sing")["result"]["isError"], true);
        assert!(ask(json!({"id": 3, "method": "dance"})).unwrap()["error"].is_object());
    }
}
