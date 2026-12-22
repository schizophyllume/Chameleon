# Chameleon

An agent harness that's bare bones by default and easy to add to. The plan is in [DESIGN.md](DESIGN.md).

It's early. There's a window and a terminal version, and only Linux has been tested so far. Each agent has their own folder, personality, memory, keepsakes and transcripts. They keep running in the background, and can wake up on a timer.

## Try it
You need [Rust](https://rustup.rs). From this folder:

```
cargo install --path crates/cli
chameleon new
chameleon chat NAME
```

Setup asks how to connect to a model:
- **Claude Code, Codex or Antigravity:** uses your own copy. Install it and sign in there first. Antigravity hasn't been tried with a real account yet.
- **API providers, resellers and local models:** uses pi, which needs Node 22.19 or newer. Chameleon tells you how to install it the first time.

In a terminal chat:
- `/give FILE` gives your agent a file
- `/stop` stops what they're doing
- `/new` starts a new chat
- `/quit` leaves. They keep running.

## The window
The window is built separately, because it needs [Tauri's system packages](https://v2.tauri.app/start/prerequisites/):
```
cargo build -p chameleon -p chameleon-app
./target/debug/chameleon-app
```
The first time, a wizard helps you make an agent, one question at a time, starting with how they remember. After that:
- **The side panel** shows an agent's model, heartbeat, cache, permissions, personality and lifetime tokens. Click a setting to change it.
- **Settings** has the look (colours, corners, fonts), starting at login, and your own word for "agent" if you'd like a different one.

The page is plain HTML, CSS and JavaScript in [app/ui](app/ui), with nothing to compile it with, so it's easy to change. The wizard's questions are a list in [wizard.js](app/ui/wizard.js), and the settings menu's sections are a list in [settings.js](app/ui/settings.js).

## Running in the background
```
chameleon status            your agents, their heartbeats and any errors
chameleon start             chat does this for you
chameleon stop              stops every agent
chameleon service install   start whenever you log in
chameleon service remove    undo that
```
The service uses systemd, OpenRC, dinit or runit (with turnstile), whichever you have. With anything else on Linux it uses your desktop's autostart, and on Windows a startup entry. Those two start Chameleon but don't restart it if it crashes.

Only systemd has been tested on a real system so far.

## Your plan, used the way it's meant to be
If you use a Claude, ChatGPT or Google plan, Chameleon runs the official app you installed and signed in to. It doesn't pretend to be that app, change it, or read or store your login.

This matters because [Anthropic doesn't let other apps use Claude plan logins themselves](https://code.claude.com/docs/en/legal-and-compliance), but does allow running the real, unmodified Claude Code. (Checked in December 2026. Rules can change.)

## Where things are
Agents live in `~/chameleon/profiles/`, or in the folder set by `CHAMELEON_HOME`:
```
profile.toml    settings
SOUL.md         who they are
memory/         MEMORY.md, which they always see, and archive/, which they can search
keepsakes/      things they chose to keep
transcripts/    one file per chat
usage.json      how many tokens they've used in total
```
Next to `profiles/`, `theme.toml` is how the window looks and `config.toml` has your word for "agent".

You can read and edit all of it. API keys are in your system keyring, not here.

## What agents can touch
Only their own memory and keepsakes, unless you allow more in setup:
- **Folders:** they can read and change files in the ones you list.
- **Commands:** a command can reach everything you can, not just those folders.
- **Ask first:** on by default. You see each change or command and can say no.

With Claude Code, the program itself tells the agent your email address. Chameleon can't turn that off, so it tells the agent to keep it private.

## Adding to it
[DESIGN.md](DESIGN.md) explains the parts and why they're split that way. The files to change for:
- **A tool:** list it and handle it in [daemon/src/tools.rs](crates/daemon/src/tools.rs). Tools that ask the user first go in the first `match` in `call`.
- **An agent setting:** [core/src/profile.rs](crates/core/src/profile.rs), then where it's asked: [cli/src/setup.rs](crates/cli/src/setup.rs), and [wizard.js](app/ui/wizard.js) and [side.js](app/ui/side.js) for the window.
- **An engine:** its own file in [engine/src](crates/engine/src) that implements `Protocol`, then `Engine` in [lib.rs](crates/engine/src/lib.rs), `EngineSettings` in [core/src/profile.rs](crates/core/src/profile.rs), [daemon/src/models.rs](crates/daemon/src/models.rs), both setups above, and [app/src/main.rs](app/src/main.rs).

## Tests
```
cargo test
cargo test -p chameleon-app
```
