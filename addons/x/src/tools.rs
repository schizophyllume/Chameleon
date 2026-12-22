//! Posting and reading.

use crate::account::{X, current, encoded};
use crate::seen;
use chameleon_addon::{invalid, optional, required, serve, text, tool};
use serde_json::{Value, json};
use std::io;
use std::path::Path;

pub fn run(x: &X, data: &Path) -> io::Result<()> {
    serve("x", tools(), |name, arguments| call(x, data, name, arguments))
}

fn tools() -> Value {
    json!([
        tool(
            "post",
            "Post on X, where anyone can see it. 280 characters at most. A link makes it cost the \
             user over ten times as much.",
            &["text"],
            json!({
                "text": text("What to post"),
                "reply_to": text("The ID of a post that mentions you, to answer it. Once each.")
            })
        ),
        tool(
            "delete_post",
            "Delete one of your posts on X.",
            &["id"],
            json!({"id": text("Its ID")})
        ),
        tool(
            "read_post",
            "Read a post on X. Costs the user a little.",
            &["id"],
            json!({"id": text("Its ID or link")})
        ),
        tool(
            "read_posts",
            "Read someone's newest posts on X. Costs the user a little for each one.",
            &["name"],
            json!({
                "name": text("Their @name, or yours"),
                "count": {"type": "integer", "description": "5 if you leave it out, 50 at most"}
            })
        ),
    ])
}

fn call(x: &X, data: &Path, name: &str, arguments: &Value) -> io::Result<String> {
    let account = current(x, data)?;
    let ask =
        |method: &str, path: &str, body: Option<&Value>| x.ask(&account.access, method, path, body);
    match name {
        "post" => {
            let words = required(arguments, "text")?.trim();
            let reply_to = optional(arguments, "reply_to").map(id).transpose()?;
            let mut post = json!({"text": words});
            seen::change(data, |seen| {
                seen.check_names(words)?;
                reply_to.as_ref().map_or(Ok(()), |id| seen.answer(id))
            })?;
            if let Some(id) = &reply_to {
                post["reply"] = json!({"in_reply_to_tweet_id": id});
            }
            let posted = ask("POST", "/2/tweets", Some(&post));
            if let (Err(_), Some(id)) = (&posted, &reply_to) {
                seen::change(data, |seen| {
                    seen.unanswer(id);
                    Ok(())
                })?;
            }
            let id = posted?["data"]["id"].as_str().unwrap_or_default().to_owned();
            Ok(format!("posted: https://x.com/{}/status/{id}", account.name))
        }
        "delete_post" => {
            ask("DELETE", &format!("/2/tweets/{}", id(required(arguments, "id")?)?), None)?;
            Ok("deleted".into())
        }
        "read_post" => {
            let id = id(required(arguments, "id")?)?;
            let found = ask("GET", &format!("/2/tweets/{id}?{FIELDS}&expansions=author_id"), None)?;
            let author = found["includes"]["users"][0]["username"].as_str().unwrap_or("someone");
            Ok(format!("@{author}, {}", line(&found["data"])))
        }
        "read_posts" => {
            let name = required(arguments, "name")?.trim().trim_start_matches('@');
            let person = match name.eq_ignore_ascii_case(&account.name) {
                true => account.id.clone(),
                false => {
                    let path = format!("/2/users/by/username/{}", encoded(name));
                    let found = ask("GET", &path, None)?;
                    id(found["data"]["id"].as_str().unwrap_or_default())?
                }
            };
            let count = arguments["count"].as_u64().unwrap_or(5).clamp(5, 50);
            let path = format!("/2/users/{person}/tweets?max_results={count}&{FIELDS}");
            let found = ask("GET", &path, None)?;
            let lines: Vec<_> = found["data"].as_array().into_iter().flatten().map(line).collect();
            Ok(if lines.is_empty() { "nothing yet".into() } else { lines.join("\n\n") })
        }
        _ => Err(invalid(format!("there's no tool called {name}"))),
    }
}

const FIELDS: &str = "tweet.fields=created_at,public_metrics,referenced_tweets";

fn line(post: &Value) -> String {
    let text = |key: &str| post[key].as_str().unwrap_or_default().to_owned();
    let when = text("created_at").get(..16).unwrap_or_default().replace('T', " ");
    let count = |key: &str| post["public_metrics"][key].as_u64().unwrap_or_default();
    let about = &post["referenced_tweets"][0];
    let answers = match about["id"].as_str() {
        Some(id) => format!(", {} {id}", about["type"].as_str().unwrap_or("about")),
        None => String::new(),
    };
    format!(
        "{when} UTC, post {}{answers}, {} likes, {} replies:\n{}",
        text("id"),
        count("like_count"),
        count("reply_count"),
        text("text")
    )
}

/// From an ID or a link to a post.
fn id(text: &str) -> io::Result<String> {
    let last = text.trim().split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let last = last.rsplit('/').next().unwrap_or_default();
    let digits = !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| last.to_owned()).ok_or_else(|| invalid(format!("\"{text}\" isn't a post")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_an_id_or_a_link() {
        assert_eq!(id("123").unwrap(), "123");
        assert_eq!(id("https://x.com/moth/status/123?s=20").unwrap(), "123");
        assert!(id("https://x.com/moth").is_err() && id("").is_err());
        let post = json!({"id": "5", "text": "hi", "created_at": "2026-12-22T07:09:21.000Z",
            "referenced_tweets": [{"type": "replied_to", "id": "4"}]});
        assert_eq!(
            line(&post),
            "2026-12-22 07:09 UTC, post 5, replied_to 4, 0 likes, 0 replies:\nhi"
        );
    }
}
