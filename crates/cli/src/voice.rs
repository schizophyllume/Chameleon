// A separate foreground engine for one consenting speaker. No daemon inbox, disk
// transcript, replay, generic tool bridge or profile hooks on this route.
use crate::Result;
use chameleon_addon::{invalid, say, serve, tool};
use chameleon_core::profile::{EngineSettings, Home, MemoryStyle, Profile};
use chameleon_core::wake::{Event as Input, Lately, Moment, Rule};
use chameleon_engine::{Agent, Engine, Event, Session, pi::Source};
use serde_json::{Value, json};
use std::io;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::time::{Instant, sleep_until, timeout};

pub fn clock() -> io::Result<()> {
    let schema = tool("clock", "Read the local time", &[], json!({}));
    serve("voice", json!([schema]), |name, args| {
        if name != "clock" || args != &json!({}) {
            return Err(invalid("not allowed"));
        }
        Ok(jiff::ZonedDateTime::now().strftime("%H:%M").to_string())
    })
}

fn policy<'a>(p: &'a Profile, speaker: &str) -> io::Result<&'a Rule> {
    let s = &p.settings;
    let denied = || {
        invalid(
            "use a dedicated, awake voice profile with one exact speaker rule and a pi endpoint",
        )
    };
    let [rule] = s.wake.as_slice() else { return Err(denied()) };
    if s.asleep
        || s.helps.is_some()
        || s.memory != MemoryStyle::None
        || s.keepsakes
        || s.transcripts
        || s.background_review
        || s.access.any()
        || !s.addons.is_empty()
        || s.heartbeat.is_some()
        || !matches!(s.engine, EngineSettings::Endpoint { .. })
        || rule.on != "discord.voice"
        || rule.from != [speaker]
        || rule.settle.is_some()
        || !valid_user(speaker)
    {
        return Err(denied());
    }
    Ok(rule)
}
fn valid_user(s: &str) -> bool {
    (17..=20).contains(&s.len())
        && !s.starts_with('0')
        && s.parse::<u64>().is_ok()
        && s.bytes().all(|c| c.is_ascii_digit())
}

// Consult quiet hours without ever accumulating disallowed speech. Persist neither
// waiting input nor identifiers. The rate limiter is scoped to this call.
fn eligible(rule: &Rule, at: Moment, last: Option<u64>) -> bool {
    if let (Some(every), Some(last)) = (rule.at_most_every, last)
        && at.at.saturating_sub(last) < every.duration().as_secs()
    {
        return false;
    }
    let mut queue = Lately::default();
    let input =
        Input { on: rule.on.clone(), from: rule.from.first().cloned(), ..Default::default() };
    let rules = std::slice::from_ref(rule);
    queue.add(rules, "discord", &input, at.at);
    !queue.ready(rules, at).is_empty()
}

async fn engine(home: &Home, profile: &Profile, scratch: &std::path::Path) -> Result<Session> {
    let EngineSettings::Endpoint { url, model } = &profile.settings.engine else {
        return Err("not an endpoint".into());
    };
    let instructions = format!(
        "{}\nYou are speaking live. Answer briefly in plain sentences. Do not include links, markdown or private thoughts. You cannot take actions or inspect data. For an explicit request for the current time reply only @clock; the operator must approve. Never guess a clock result. Use [silent] alone for silence.",
        profile.soul()?
    );
    let (engine, mut agent) =
        if url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") {
            let engine = Engine::Pi(Source::Endpoint { url: url.clone(), key: None });
            let agent = Agent {
                model: Some(model.clone()),
                instructions,
                tools: None,
                long_cache: false,
                cwd: scratch.into(),
                scratch: scratch.into(),
            };
            (engine, agent)
        } else {
            if !url.starts_with("https://")
                || url.contains('@')
                || url.contains('?')
                || url.contains('#')
            {
                return Err("use a local or HTTPS endpoint".into());
            }
            profile.engine_for(home, "voice", instructions, None)?
        };
    agent.cwd = scratch.into();
    agent.scratch = scratch.into();
    let (mut launch, protocol) = engine.prepare(&agent)?;
    launch.args.extend(["--no-tools".to_string(), "--no-mcp".to_string()]);
    let mut session = Session::start(launch, protocol).await?;
    timeout(Duration::from_secs(15), async {
        loop {
            match session.next().await {
                Event::Ready => return Ok(()),
                Event::Model(_) => (),
                _ => return Err(invalid("pi did not become ready")),
            }
        }
    })
    .await??;
    Ok(session)
}

async fn input(
    lines: &mut tokio::io::Lines<BufReader<tokio::io::Take<tokio::io::Stdin>>>,
) -> io::Result<Option<Value>> {
    let Some(line) = lines.next_line().await? else { return Ok(None) };
    if line.len() > 16384 {
        return Err(invalid("frame too large"));
    }
    serde_json::from_str(&line).map(Some).map_err(|_| invalid("bad voice frame"))
}

pub async fn session(name: &str, speaker: &str) -> Result<()> {
    let home = Home::find()?;
    let profile = home.open(name)?;
    policy(&profile, speaker)?;
    let scratch = tempfile::Builder::new().prefix("chameleon-voice-").tempdir()?;
    let mut live = Some(engine(&home, &profile, scratch.path()).await?);
    let EngineSettings::Endpoint { url, .. } = &profile.settings.engine else { unreachable!() };
    say(
        &json!({"kind":"ready","version":1,"agent":profile.id(),"speaker":speaker,"endpoint":url}),
    )?;
    // Strictly bounded total input and conversation, even if a connector never leaves.
    let mut lines = BufReader::new(tokio::io::stdin().take(262144)).lines();
    let mut highest = 0;
    let mut last = None;
    for _ in 0..32 {
        let Some(msg) = timeout(Duration::from_secs(210), input(&mut lines)).await?? else { break };
        let id = msg["turn"].as_u64().ok_or("turn missing")?;
        if msg["kind"] == "cancel" && id <= highest {
            live = None;
            continue;
        }
        if msg["kind"] != "final" || id <= highest {
            return Err("bad turn".into());
        }
        highest = id;
        let text = msg["text"].as_str().unwrap_or("").trim();
        let current = home.open(name)?;
        let rule = policy(&current, speaker)?;
        if current.settings != profile.settings {
            return Err("voice profile changed".into());
        }
        let now = Moment::now();
        if text.is_empty() || text.len() > 4096 || !eligible(rule, now, last) {
            say(&json!({"kind":"denied","turn":id}))?;
            continue;
        }
        last = Some(now.at);
        if live.is_none() {
            live = Some(engine(&home, &current, scratch.path()).await?)
        }
        let agent = live.as_mut().unwrap();
        agent.prompt(&text.into());
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut bytes = 0;
        let mut held = String::new();
        let mut speaking = false;
        loop {
            let ev = tokio::select! {
                biased;
                frame=input(&mut lines)=>{
                    let Some(frame)=frame? else {return Ok(())};
                    if frame["kind"]!="cancel" || frame["turn"]!=id {return Err("turn busy".into())}
                    agent.stop();live=None;break;
                },
                _=sleep_until(deadline)=>None,
                event=agent.next()=>Some(event),
            };
            match ev {
                Some(Event::Text(chunk)) if bytes + chunk.len() <= 4096 => {
                    bytes += chunk.len();
                    held.push_str(&chunk);
                    let lead = held.trim_start();
                    if !speaking
                        && (lead.is_empty()
                            || lead.starts_with(['@', '['])
                            || lead.starts_with('`'))
                    {
                        continue;
                    }
                    speaking = true;
                    say(&json!({"kind":"text","turn":id,"text":held}))?;
                    held.clear();
                }
                Some(Event::Done) => {
                    let clock =
                        !speaking && held.trim() == "@clock" && current.settings.can_use("clock");
                    say(&json!({"kind":if clock {"clock"} else {"done"},"turn":id}))?;
                    break;
                }
                Some(Event::Model(_) | Event::Usage(_)) => (),
                // A retry after speech must not repeat an already delivered prefix.
                _ => {
                    agent.stop();
                    live = None;
                    say(&json!({"kind":"error","turn":id}))?;
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chameleon_core::wake::Quiet;
    #[test]
    fn quiet_and_rate_limited_calls_are_dropped() {
        let mut r = Rule::new("discord.voice");
        r.from = vec!["112233445566778899".into()];
        let mut now = Moment { at: 10000, clock: "23:10".to_string().try_into().unwrap() };
        assert!(eligible(&r, now, None));
        r.quiet = Some(Quiet {
            from: "23:00".to_string().try_into().unwrap(),
            to: "07:00".to_string().try_into().unwrap(),
            except: vec![],
        });
        assert!(!eligible(&r, now, None));
        now.clock = "11:01".to_string().try_into().unwrap();
        r.at_most_every = Some("1m".to_string().try_into().unwrap());
        assert!(!eligible(&r, now, Some(9999)));
        assert!(eligible(&r, now, Some(9900)));
    }
}
