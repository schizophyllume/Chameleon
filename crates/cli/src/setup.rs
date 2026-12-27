//! Setup for a new agent, in the terminal. The work itself is in `chameleon-core`.

use crate::{Result, service, words};
use chameleon_core::access::{Access, Ask, Reach};
use chameleon_core::config::{Config, TERMS};
use chameleon_core::heartbeat::{Every, Heartbeat};
use chameleon_core::profile::{
    Cache, EngineSettings, Home, MemoryStyle, NewAgent, Own, Settings, picture_type,
};
use chameleon_core::secrets;
use chameleon_daemon::install::{self, Need, Part};
use chameleon_engine::pi::is_claude_plan_login;
use std::io::{IsTerminal, Write, stdin, stdout};
use std::path::PathBuf;

pub fn run(home: &Home) -> Result<()> {
    println!("{}", words(home).apply("Let's make a new agent."));
    println!("Press Enter to take the answer in [brackets].\n");

    // Once, not for every agent.
    if !home.is_set_up() {
        for term in TERMS {
            println!("- {term}");
        }
        if !yes_or_no("Agree?", true)? {
            return Ok(());
        }
        println!();
        let mut config = Config::load(home)?;
        config.you.name = optional("What should they call you? Press Enter to skip.")?;
        config.you.pronouns = optional("Your pronouns? Press Enter to skip.")?;
        config.save(home)?;
        println!();
    }

    let mut up_to_them = vec![];
    let name = loop {
        let name = ask("What's their name? Press Enter to let them decide later.", Some(""))?;
        if name.is_empty() {
            up_to_them.push(Own::Name);
            break name;
        }
        match home.check_name(&name) {
            Ok(()) => break name,
            Err(error) => println!("  {error}"),
        }
    };
    let pronouns =
        optional("Their pronouns? Press Enter for \"they\", or say \"later\" to let them decide.")?;
    let pronouns = pronouns.filter(|pronouns| {
        let later = pronouns.eq_ignore_ascii_case("later");
        up_to_them.extend(later.then_some(Own::Pronouns));
        !later
    });
    let picture = loop {
        let path = ask("A picture of them? Give a file, or press Enter to skip.", Some(""))?;
        if path.is_empty() {
            break None;
        }
        let path = file_path(&path);
        match picture_type(&path) {
            Err(error) => println!("  {error}"),
            Ok(_) if path.is_file() => break Some(path),
            Ok(_) => println!("  there's no file at {}", path.display()),
        }
    };
    println!("\nWho are they? Write as much as you like, then an empty line to finish.");
    println!("(Leave it empty to start blank.)");
    let mut soul = String::new();
    loop {
        let line = read_line("  ")?;
        if line.is_empty() {
            break;
        }
        soul.push_str(&line);
        soul.push('\n');
    }

    let can_edit_self = yes_or_no("Let them edit this and their pronouns?", true)?;

    let (engine, key) = engine(home)?;

    let memory = match choose(
        "How should they remember things?",
        &[
            "A small memory they always see, and an archive they can search",
            "Just the small memory",
            "No memory: every chat starts fresh",
        ],
    )? {
        0 => MemoryStyle::Archive,
        1 => MemoryStyle::File,
        _ => MemoryStyle::None,
    };
    let transcripts = yes_or_no(
        "\nKeep a full record of every chat? They can look back through it, and chats carry on \
             after a restart.",
        true,
    )?;
    let private_transcripts =
        transcripts && yes_or_no("Keep that record from them, so only you can look back?", false)?;
    let background_review = transcripts
        && memory != MemoryStyle::None
        && yes_or_no(
            "Background review? A copy of them reads each chat over and saves what they missed. \
             Without it, their memory is up to them.",
            false,
        )?;
    let keepsakes = yes_or_no(
        "Give them a keepsakes folder, for pictures and moments they want to keep?",
        true,
    )?;
    let access = access(Config::load(home)?.projects)?;
    if access.shell && access.reach == Reach::Container {
        get_ready(home, Part::Container)?;
    }
    let heartbeat = heartbeat()?;

    // The key first: if the keyring fails, there's no half-working agent.
    if let (Some(name), Some(key)) = (engine.key_name(), key) {
        secrets::set(name, &key)?;
    }
    let settings = Settings {
        name,
        memory,
        transcripts,
        private_transcripts,
        keepsakes,
        cache: Cache::default(),
        addons: vec![],
        addon_settings: Default::default(),
        skills: vec![],
        tools_off: vec![],
        web: vec![],
        missed: Default::default(),
        pronouns,
        asleep: false,
        up_to_them,
        tell_time: false,
        background_review,
        can_edit_self,
        effort: None,
        engine,
        access,
        heartbeat,
        wake: vec![],
        helps: None,
    };
    let profile = home.create(NewAgent { settings, soul, prompt: Default::default(), picture })?;
    println!("\n{} is ready, in {}", profile.settings.name, profile.folder.display());
    if profile.settings.heartbeat.is_some() {
        println!("\nHeartbeats only happen while Chameleon is running.");
        if yes_or_no("Start it now, and whenever you log in?", true)?
            && let Err(error) = service::install(home)
        {
            // The agent is made, so this isn't a failed setup.
            println!("  that didn't work: {error}");
        }
    }
    println!("Talk to them with: chameleon chat \"{}\"", profile.settings.name);
    Ok(())
}

/// `projects` is whether the user has any use for them.
fn access(projects: bool) -> Result<Access> {
    let mut access = Access::default();
    let container = match chameleon_daemon::container::runtime() {
        Some(_) => "",
        None => " (needs Podman or Docker)",
    };
    access.reach = match choose(
        "What can they touch?",
        &[
            &format!("Commands run in a container with only the folders you add{container}"),
            "Everything you can",
            "The folders you add, on trust: they're told to stay there, but a command could leave",
        ],
    )? {
        0 => Reach::Container,
        1 => Reach::Everything,
        _ => Reach::Trust,
    };
    if access.reach != Reach::Everything {
        println!("\nWhich folders? One per line, then an empty line.");
    }
    while access.reach != Reach::Everything {
        let line = read_line("  ")?;
        if line.is_empty() {
            break;
        }
        let folder = file_path(&line);
        if folder.is_dir() {
            access.folders.push(std::path::absolute(folder)?);
        } else {
            println!("  there's no folder at {}", folder.display());
        }
    }
    access.shell = yes_or_no("Can they run commands?", true)?;
    access.projects = projects
        && yes_or_no(
            "Can they start and steer sessions in your projects? Those go by each project's own \
             permissions, not what you pick here.",
            false,
        )?;
    access.ask = Ask::Never;
    if access.any() {
        access.ask = match choose(
            "Ask you before each change or command?",
            &["Never", "Risky ones: a model reads each one first, and can miss things", "Always"],
        )? {
            0 => Ask::Never,
            1 => Ask::Risky,
            _ => Ask::Always,
        };
    }
    Ok(access)
}

fn heartbeat() -> Result<Option<Heartbeat>> {
    println!("\nA heartbeat wakes them up regularly, even when nobody's talking to them.");
    let every = loop {
        let answer = ask("How often? Such as 30m, 2h or 1d. Press Enter for never.", Some(""))?;
        if answer.is_empty() {
            return Ok(None);
        }
        match Every::try_from(answer) {
            Ok(every) => break every,
            Err(error) => println!("  {error}"),
        }
    };
    let message = ask("What should it say to them?", Some("This time is yours."))?;
    let can_rewrite = yes_or_no("Can they rewrite that?", false)?;
    let can_choose_next = yes_or_no(
        &format!(
            "Can they choose when the next one is? If they don't, it's {}.",
            String::from(every)
        ),
        false,
    )?;
    Ok(Some(Heartbeat { every, message, can_rewrite, can_choose_next }))
}

/// The engine, and its key if there's a new one to save.
fn engine(home: &Home) -> Result<(EngineSettings, Option<String>)> {
    let installed = |program: &str| match which::which(program) {
        Ok(_) => "",
        Err(_) => " (not installed)",
    };
    let choice = choose(
        "How should they connect to a model?",
        &[
            &format!("Your Claude Code{}", installed("claude")),
            &format!("Your Codex{}", installed("codex")),
            &format!("Your Antigravity{}", installed("agy")),
            "An API provider, such as OpenRouter, Anthropic or OpenAI",
            "A local model or a reseller, by its address",
        ],
    )?;
    let part = [Part::Claude, Part::Codex, Part::Antigravity, Part::Pi, Part::Pi][choice];
    get_ready(home, part)?;
    let own_model = "Which model? Press Enter for the default.";
    Ok(match choice {
        0 => (EngineSettings::Claude { model: optional(own_model)? }, None),
        1 => (EngineSettings::Codex { model: optional(own_model)? }, None),
        2 => (EngineSettings::Antigravity {}, None),
        3 => {
            let provider = ask("Which provider?", Some("openrouter"))?.to_lowercase();
            let model = ask("Which model? Use the provider's name for it.", None)?;
            let key = key(&provider, "Its API key?")?;
            (EngineSettings::Provider { provider, model }, key)
        }
        _ => {
            let url = ask("What's its address?", Some("http://localhost:11434/v1"))?;
            let model = ask("Which model?", None)?;
            let key = key(&url, "Its API key? Press Enter if it doesn't need one.")?;
            (EngineSettings::Endpoint { url, model }, key)
        }
    })
}

/// Offers to install a part, or sign in to it, if that's still to do.
fn get_ready(home: &Home, part: Part) -> Result<()> {
    // Setup runs on a thread of its own, so it can wait here.
    let runtime = tokio::runtime::Handle::current();
    while let Some(need) = runtime.block_on(install::need(home, part))? {
        let (step, question) = match need {
            Need::Install { from, to } => {
                ("install", format!("\nThis isn't installed yet. Get it from {from}, into {to}?"))
            }
            Need::SignIn => ("sign in", "\nYou aren't signed in. Do that now?".into()),
        };
        if !yes_or_no(&question, true)? {
            break;
        }
        if let Err(error) = runtime.block_on(crate::install(home, step, part)) {
            println!("  that didn't work: {error}");
            if !yes_or_no("Try again?", true)? {
                break;
            }
        }
    }
    Ok(())
}

/// Asks for a key without showing it. None keeps whatever is already saved.
fn key(name: &str, question: &str) -> Result<Option<String>> {
    if secrets::get(name)?.is_some()
        && yes_or_no(&format!("Use the key you saved for {name}?"), true)?
    {
        return Ok(None);
    }
    loop {
        print!("{question} It goes in your system keyring.\n> ");
        stdout().flush()?;
        let key = match stdin().is_terminal() {
            true => rpassword::read_password()?,
            false => read_line("")?,
        };
        let key = key.trim();
        if is_claude_plan_login(key) {
            println!("  That's a Claude plan login, not an API key. For a plan, use Claude Code.");
            continue;
        }
        return Ok((!key.is_empty()).then(|| key.to_owned()));
    }
}

fn read_line(prompt: &str) -> Result<String> {
    print!("{prompt}");
    stdout().flush()?;
    let mut line = String::new();
    if stdin().read_line(&mut line)? == 0 {
        return Err("setup stopped, nothing was saved".into());
    }
    Ok(line.trim().to_owned())
}

/// Without a default, asks again until there's an answer.
pub fn ask(question: &str, default: Option<&str>) -> Result<String> {
    loop {
        println!("{question}");
        let shown = default.filter(|default| !default.is_empty());
        let answer = read_line(&shown.map_or("> ".into(), |default| format!("[{default}] > ")))?;
        match default {
            _ if !answer.is_empty() => return Ok(answer),
            Some(default) => return Ok(default.into()),
            None => {}
        }
    }
}

pub fn optional(question: &str) -> Result<Option<String>> {
    Ok(Some(ask(question, Some(""))?).filter(|answer| !answer.is_empty()))
}

/// Returns the position of the chosen option. The first is the default.
pub fn choose(question: &str, options: &[&str]) -> Result<usize> {
    println!("\n{question}");
    for (number, option) in options.iter().enumerate() {
        println!("  {}. {option}", number + 1);
    }
    loop {
        let answer = read_line("[1] > ")?;
        if answer.is_empty() {
            return Ok(0);
        }
        match answer.parse::<usize>() {
            Ok(number) if (1..=options.len()).contains(&number) => return Ok(number - 1),
            _ => println!("  a number from 1 to {}, please", options.len()),
        }
    }
}

pub fn yes_or_no(question: &str, default: bool) -> Result<bool> {
    println!("{question}");
    let shown = if default { "yes" } else { "no" };
    loop {
        match read_line(&format!("[{shown}] > "))?.to_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("  yes or no, please"),
        }
    }
}

/// A path as people paste them: maybe quoted, maybe starting with `~`.
pub fn file_path(text: &str) -> PathBuf {
    let text = text.trim().trim_matches(['"', '\'']);
    match (text.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => text.into(),
    }
}
