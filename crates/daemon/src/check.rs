//! "Ask about risky ones" with Claude Code: its own check ("auto mode") reads each action, with
//! what's been said in the chat. It only refuses, so this asks the user and lets a yes through.

use crate::tools::Tools;
use chameleon_core::access::Ask;
use serde_json::{Value, json};

/// A tool's name and its arguments.
type Call = (String, Value);

#[derive(Default)]
pub struct Checked {
    /// Said yes to by the user, and about to be tried again.
    allowed: Vec<Call>,
    /// Gone to Claude Code's check, so any that reach their tool are fine.
    sent: Vec<Call>,
}

impl Checked {
    /// Whether this was checked before it got here. Only counts once.
    pub fn take(&mut self, name: &str, arguments: &Value) -> bool {
        take(&mut self.sent, name, arguments)
    }
}

fn take(calls: &mut Vec<Call>, name: &str, arguments: &Value) -> bool {
    let at = calls.iter().position(|(its, with)| its == name && with == arguments);
    at.map(|at| calls.remove(at)).is_some()
}

/// Answers Claude Code's hooks.
pub async fn hook(tools: &Tools<'_>, asked: &Value) -> Value {
    let given = |key: &str| asked[key].as_str().unwrap_or_default();
    let event = given("event");
    let answer = |mut answer: Value| {
        answer["hookEventName"] = event.into();
        json!({"hookSpecificOutput": answer})
    };
    let name = given("tool").trim_start_matches("mcp__chameleon__");
    let arguments: Value = serde_json::from_str(given("arguments")).unwrap_or_default();
    let what = tools.what(name, &arguments);
    let checked = &tools.agent.checked;
    if event == "PreToolUse" {
        let allow = || answer(json!({"permissionDecision": "allow"}));
        // It doesn't check with every model. The tool looks after everything it doesn't check,
        // and says what's wrong with a call that can't work.
        let checks = given("mode") == "auto"
            && tools.profile.settings.access.ask == Ask::Risky
            && matches!(what, Ok(Some(_)));
        if !checks {
            return allow();
        }
        let agreed = tools.agent.is_allowed(&tools.kind(name, &arguments));
        let mut checked = checked.lock().unwrap();
        checked.sent.push((name.into(), arguments.clone()));
        if agreed {
            return allow();
        }
        return match take(&mut checked.allowed, name, &arguments) {
            true => answer(json!({"permissionDecision": "allow",
                "additionalContext": tools.agent.tell("The user was asked about this, and said yes.")})),
            false => json!({}),
        };
    }
    // It said no.
    checked.lock().unwrap().take(name, &arguments);
    let Ok(Some(what)) = what else { return json!({}) };
    let (why, all) = (reason(given("why")), tools.kind(name, &arguments));
    let said = tools.agent.ask_each(what, Some(why), &all).await;
    let mut checked = checked.lock().unwrap();
    match (event, said) {
        ("PermissionRequest", Ok(())) => {
            checked.sent.push((name.into(), arguments));
            answer(json!({"decision": {"behavior": "allow"}}))
        }
        ("PermissionRequest", Err(no)) => {
            answer(json!({"decision": {"behavior": "deny", "message": no.to_string()}}))
        }
        (_, Ok(())) => {
            checked.allowed.push((name.into(), arguments));
            answer(json!({"retry": true}))
        }
        (_, Err(_)) => json!({}),
    }
}

/// Usually the name of a rule, such as `[Destructive or Unwanted Actions]`.
fn reason(why: &str) -> String {
    let Some(rule) = why.strip_prefix('[').and_then(|why| why.strip_suffix(']')) else {
        return if why.is_empty() { "Claude Code's check stopped this" } else { why }.into();
    };
    let mut letters = rule.chars();
    letters.next().into_iter().chain(letters.flat_map(char::to_lowercase)).collect()
}

#[cfg(test)]
mod tests {
    use crate::agent::Agent;
    use crate::tools::tests::{agent, call};
    use crate::wire::Update;
    use chameleon_core::access::{Access, Ask, Reach};
    use serde_json::{Value, json};

    async fn hook(agent: &Agent, event: &str, mode: &str, command: &str) -> Value {
        let arguments = json!({ "command": command }).to_string();
        let asked = json!({"event": event, "mode": mode, "arguments": arguments,
            "tool": "mcp__chameleon__run_command", "why": "[Deletes Things]"});
        let (_, said) = call(agent, "check", asked).await;
        let said: Value = serde_json::from_str(said[0]["text"].as_str().unwrap()).unwrap();
        said["hookSpecificOutput"].clone()
    }

    #[tokio::test]
    async fn a_yes_lets_the_same_call_through_once() {
        let folder = tempfile::tempdir().unwrap();
        let access = Access {
            reach: Reach::Everything,
            folders: vec![folder.path().into()],
            shell: true,
            ask: Ask::Risky,
            ..Access::default()
        };
        let agent = agent(folder.path(), access);
        assert!(
            hook(&agent, "PreToolUse", "auto", "touch a").await.is_null(),
            "Claude Code checks"
        );
        for allow in [false, true] {
            let (mut updates, _) = agent.follow();
            let answering = async {
                loop {
                    if let Ok(Update::Ask { ask, what, why, .. }) = updates.recv().await {
                        assert_eq!(
                            (what.as_str(), why.as_deref()),
                            ("run a command\ntouch a", Some("Deletes things"))
                        );
                        return agent.answer(ask, allow);
                    }
                }
            };
            let denied = hook(&agent, "PermissionDenied", "auto", "touch a");
            let (said, _) = tokio::join!(denied, answering);
            assert_eq!(said["retry"] == true, allow);
        }
        assert!(hook(&agent, "PreToolUse", "auto", "touch b").await.is_null(), "a different one");
        let again = hook(&agent, "PreToolUse", "auto", "touch a").await;
        assert_eq!(again["permissionDecision"], "allow");
        assert!(call(&agent, "run_command", json!({"command": "touch a"})).await.0);
        assert!(agent.profile().unwrap().own_folder().join("a").exists());
        assert!(hook(&agent, "PreToolUse", "auto", "touch a").await.is_null(), "only once");

        // Without its check, the tool does its own.
        let other = hook(&agent, "PreToolUse", "default", "touch c").await;
        assert_eq!(other["permissionDecision"], "allow");
        assert!(!agent.checked.lock().unwrap().take("run_command", &json!({"command": "touch c"})));
    }
}
