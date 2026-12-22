# Chameleon

An agent harness that's bare bones by default and easy to add to. The plan is in [DESIGN.md](DESIGN.md).

**Agents can be wrong. Check anything important.**

It's early, and only Linux has been tested so far. There's a window and a terminal version. Each agent has their own folder, personality, memory, keepsakes and transcripts. They keep running in the background, and can wake up on a timer or when something happens.

## Try it
You need [Rust](https://rustup.rs). From this folder:

```
cargo install --path crates/cli
chameleon new
chameleon chat NAME
```

Setup asks how to connect to a model:
- **Claude Code, Codex or Antigravity:** uses your own copy. Antigravity hasn't been tried with a real account yet.
- **API providers, resellers and local models:** uses [pi](https://github.com/earendil-works/pi).

Whatever's missing, setup says where it comes from and offers to install it.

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
A wizard makes your first agent with you. To see it again, start from an empty folder, which leaves your agents alone: `CHAMELEON_HOME=~/chameleon-new ./target/debug/chameleon-app`. After the wizard:
- **The side panel** shows an agent's settings and lifetime tokens. Click a setting to change it. "What they're told" is everything they read at the start of a chat and where each part comes from. You can edit Chameleon's parts, turn any of their tools off, copy the whole thing, and add the time to every message.
- **Drag the edges** beside the chat to resize the list and the side panel. Double-click one to reset it.
- **Programs** are switches for things you run beside Chameleon, such as a game or a bot. There are none until you add one in Settings. The dot shows whether it's really running, and closing Chameleon leaves them on.
- **Projects** *(off until you turn it on, in the wizard or Settings)* is a tab where Claude Code or Codex works in one of your folders, a session at a time. See [Projects](#projects).
- **Settings** has the look, your name and pronouns, projects, your programs, starting at login, and your own word for "agent".

The page is plain HTML, CSS and JavaScript in [app/ui](app/ui), with nothing to compile it with, so it's easy to change. The wizard's questions are a list in [wizard.js](app/ui/wizard.js), and the settings menu's sections are a list in [settings.js](app/ui/settings.js).

## Projects
These sessions aren't your agents: they have no memory, heartbeat or personality from Chameleon. Each is the Claude Code or Codex you installed, with its own tools and your settings for it, such as `CLAUDE.md` or `AGENTS.md`.

You choose what a session can do without asking. Claude Code or Codex enforces that, not Chameleon, and containers aren't used here.

Deleting a session or taking a project away never touches the folder. The app that ran it keeps its own copy of the chat.

## Running in the background
```
chameleon sleep NAME        keeps one without running them, until `chameleon wake NAME`
chameleon delete NAME       deletes one for good, after asking
chameleon status            your agents, their heartbeats and any errors
chameleon start             chat does this for you
chameleon stop              stops every agent
chameleon programs          your programs, and whether they're running
chameleon programs on NAME  turn one on (or off)
chameleon install PART      claude, codex, antigravity, pi or container
chameleon update PART       claude, codex or antigravity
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
prompt/         your words in place of Chameleon's, if you changed any
memory/         MEMORY.md, which they always see, and archive/, which they can search
keepsakes/      things they chose to keep
transcripts/    one file per chat
home/           their home folder, if they work in a container
addons/         what their add-ons keep
skills/         skills only they have
missed/         what happened without waking them
usage.json      how many tokens they've used in total
```
Next to `profiles/`, `projects/` has your projects and what was said in them, `addons/` and `skills/` are shared by everyone, `theme.toml` is how the window looks, `config.toml` is about you, and `programs.toml` lists your programs:
```toml
[[program]]
name = "Radio"
service = "radio.service"      # one of your own systemd services

[[program]]
name = "Moth's game"
start = "steam steam://rungameid/123"
folder = "/home/you/games"     # optional
process = "Game.exe"           # only if the command opens something else and finishes
```
Turning a program off asks it to close, and makes it after 8 seconds. With `process`, that's everything of yours running under that name.

You can read and edit all of it. API keys are in your system keyring, not here.

## Who looks after their memory
They do. With **Background review** on, a copy of them also reads each chat once it goes quiet and saves what they missed. You both see what it changed. It's off by default.

If you edit their memory files yourself, they're told what changed.

You can leave their name and pronouns for them to choose. They can also edit their own personality and pronouns, unless you turn that off. The chat shows each change.

## What agents can touch
Their own memory and keepsakes, and what you choose in setup:

| | Commands can reach | Enforced? |
|---|---|---|
| **In a container** | the folders you add, and the internet | yes, by Podman or Docker |
| **Let them loose** | anything you can | nothing to enforce |
| **Just trust** | anything you can, but they're told to stay in the folders you add | no |

They can run commands without asking, unless you change **Ask me first**:
- **Risky ones:** a model reads each change or command first, and you're asked about what it stops. With Claude Code that's its own check (auto mode), which also sees the chat, so something you told them to do usually goes through. Otherwise it's a copy of the agent's model. It can miss things, so it's no replacement for a container. Antigravity can't do this.
- **Always:** you're asked every time.

Antigravity also has its own tools, which run outside the container.

With Claude Code, the program itself tells the agent your email address. Chameleon can't turn that off, so it tells the agent to keep it private.

## Add-ons, skills and helpers
An add-on is a folder that can give an agent tools, something to be told at the start of each chat, a new memory, or a connection to something that wakes them. A skill is a folder with instructions they read when they need them. Turn them on in the wizard or the side panel.

**Add-ons aren't held in by the container.** They run as you, so the window shows every command they'd run before you turn one on.

**Network** comes with Chameleon, off until you turn it on. It finds and controls lights, plugs and other devices on your local network, and refuses any address outside it. What it knows about each brand is in [a skill](addons/network/skills/devices/SKILL.md), so adding one takes words, not code.

Any script can wake an agent too, once "Wakes for" has a rule for it. Rules can wait for a burst to end or have quiet hours, and agents can suggest their own:
```
chameleon wake fern door.rang "Someone's at the door"
```

A **helper** is an agent made for one job: building a memory or an add-on you describe, or importing an agent from another app: their personality, notes, chats and keepsakes. They ask you before every change. When they're done, you can remove them, and what they made stays.

## Adding to it
[DESIGN.md](DESIGN.md) explains the parts and why they're split that way. The files to change for:
- **A tool:** list it and handle it in [daemon/src/tools.rs](crates/daemon/src/tools.rs). Tools that ask the user first go in the first `match` in `call`.
- **An add-on or skill:** no need to change Chameleon. See [docs/addons.md](docs/addons.md).
- **An add-on that comes with Chameleon:** its own folder in [addons](addons), then `OFFICIAL` in [core/src/addons.rs](crates/core/src/addons.rs) and `addon run` in [cli/src/main.rs](crates/cli/src/main.rs).
- **What an agent is told:** [core/src/instructions.rs](crates/core/src/instructions.rs), and [core/src/added.rs](crates/core/src/added.rs) for what the engines add.
- **What a helper, background review or the check for risky commands is told:** [helpers/](helpers).
- **Something to install:** [daemon/src/install.rs](crates/daemon/src/install.rs).
- **Which apps old chats can come from:** [core/src/oldchats.rs](crates/core/src/oldchats.rs). It knows exports from ChatGPT, Claude, Hermes and Discord, and what Claude Code and Codex save. Not databases, and not the pictures in chats.
- **An agent setting:** [core/src/profile.rs](crates/core/src/profile.rs), then where it's asked: [cli/src/setup.rs](crates/cli/src/setup.rs), and [wizard.js](app/ui/wizard.js) and [side.js](app/ui/side.js) for the window.
- **An engine:** its own file in [engine/src](crates/engine/src) that implements `Protocol`, then `Engine` in [lib.rs](crates/engine/src/lib.rs), `EngineSettings` in [core/src/profile.rs](crates/core/src/profile.rs), [daemon/src/models.rs](crates/daemon/src/models.rs), both setups above, and [app/src/main.rs](app/src/main.rs).

## Tests
```
cargo test
cargo test -p chameleon-app
```
