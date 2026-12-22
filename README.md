# Chameleon

An agent harness that's bare bones by default and easy to add to. The plan is in [DESIGN.md](DESIGN.md).

It's early, and terminal only for now. Each agent has their own folder, personality, memory, keepsakes and transcripts. They keep running in the background, and can wake up on a timer.

## Try it
You need [Rust](https://rustup.rs). From this folder:

```
cargo install --path crates/cli
chameleon new
chameleon chat NAME
```

Setup asks how to connect to a model:
- **Claude Code, Codex or Antigravity:** uses your own copy. Install it and sign in there first.
- **API providers, resellers and local models:** uses pi, which needs Node 22.19 or newer. Chameleon tells you how to install it the first time.

In a chat:
- `/give FILE` gives your agent a file
- `/stop` stops what they're doing
- `/new` starts a new chat
- `/quit` leaves. They keep running.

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

## Where things are
Agents live in `~/chameleon/profiles/`, or in the folder set by `CHAMELEON_HOME`:
```
profile.toml    settings
SOUL.md         who they are
memory/         MEMORY.md, which they always see, and archive/, which they can search
keepsakes/      things they chose to keep
transcripts/    one file per chat
```
You can read and edit all of it. API keys are in your system keyring, not here.

## What agents can touch
Only their own memory and keepsakes, unless you allow more in setup:
- **Folders:** they can read and change files in the ones you list.
- **Commands:** a command can reach everything you can, not just those folders.
- **Ask first:** on by default. You see each change or command and can say no.

With Claude Code, the program itself tells the agent your email address. Chameleon can't turn that off, so it tells the agent to keep it private.

## Tests
```
cargo test
```
