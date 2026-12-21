# Chameleon design (draft 3, 21 Dec 2026)

A public, open agent harness. Bare bones by default, does the basics well, and is easy to add anything to.

Status: the engine test (build step 1) exists; see the [README](README.md). Items marked **(proposed)** haven't been agreed yet.

## Goals
1. Bare minimum by default. Anything not everyone needs is an add-on.
2. Works with Codex, Claude Code and Antigravity logins, any API provider or reseller, and local models.
3. A very customizable GUI: colours, corners, fonts, side panels, custom buttons, agent monitors.
4. Every agent has its own tidy profile folder, made by a friendly setup.
5. If an add-on doesn't exist, your agent can help you make it.
6. The repo stays organized.
7. Runs on Linux and Windows.
8. No silent failures. Every error is visible somewhere a person will look.

## Core or add-on?
| Core | Add-on (off by default) |
|---|---|
| profiles + setup | Discord and other chat apps |
| model connections | voice |
| chat, stop, mid-turn messages | web search |
| files + shell, with permissions | smart lights, games, VRChat etc. |
| memory, skills, MCP | extra monitors and panels |
| secrets | community directory (maybe, later) |
| optional transcripts + keepsakes | |
| heartbeat + waking on events | event sources, such as Discord, X or email |
| GUI + themes | |

## Connecting to models
Chameleon is Rust. It runs one engine process per agent. There are two kinds of engine:

**1. pi**, for API keys, resellers, local models and the plan logins pi supports. [pi](https://github.com/earendil-works/pi) does the agent loop. Chameleon talks to it over its RPC mode.

**2. Official apps**, for Claude Code, Codex and Antigravity. The user installs the official app and signs in there. Chameleon runs it unmodified: Claude Code through its JSON streaming mode, Codex through its app server, and Antigravity through the [Agent Client Protocol](https://agentclientprotocol.com/get-started/agents) (ACP). Chameleon never sees or stores those login tokens.

| Login | Route | Rules, as checked 21 Dec 2026 |
|---|---|---|
| Antigravity | official app, `agy acp` | Terms allow the unmodified app with another UI. Using its login token elsewhere is banned. (Read via a third-party page quoting Google.) |
| Codex / ChatGPT | official app, or OpenAI's ChatGPT plan sign-in | OpenAI documents plan use for open-source, locally hosted apps. Paid or hosted apps must ask. |
| Claude Code | official `claude` program, run directly | Allowed without asking, under [Anthropic's conditions](https://code.claude.com/docs/en/legal-and-compliance) (below). |
| API keys, resellers | pi | Fine. Not for Claude plan logins (below). |
| Local (Ollama, LM Studio, vLLM, llama.cpp) | pi | Fine |

**Claude Code conditions:**
- Run the user's own unmodified `claude` program, not the Agent SDK libraries or an adapter built on them.
- Users sign in through Claude Code itself. Never read, copy or store their login.
- Don't hide or disable any of its sign-in methods.
- Never pay for or resell anyone's Claude usage.
- Say "runs Claude Code" in plain text only. No Claude names or logos in Chameleon's branding.
- Running it in a product means agreeing to Anthropic's Commercial Terms. Read these before release.

**pi never gets a Claude plan login.** pi can sign in to one itself, but Anthropic doesn't allow other apps to do that. Chameleon doesn't offer it, and refuses a Claude plan token given as an API key.

**The tradeoff:** official apps bring their own system prompt, compaction and caching, so Chameleon has less control there than with pi. The GUI should show what each engine supports instead of pretending they're all the same.

Memory, keepsakes and add-on tools are offered to agents through MCP, so one version should work with both kinds of engine.

## Waking up
Two things can wake an agent: a timer or an event. Both are core and go through the same path.

### Heartbeat (timer)
- The user sets how often, and writes the message the agent gets.
- Runs in the daemon, so it works with every engine, with the GUI closed and with no add-ons.
- Belongs to the agent, not a chat session. Starting a new session or renaming something can't stop it.
- The agent can choose to do nothing.
- If one fails, it's logged as a warning and shown in the GUI. The next one still happens.
- The GUI shows the last one, its result and the next one.

### Events
Core doesn't know what Discord, X or email are. An add-on sends an event in one shared format, and the user's rules decide whether it wakes the agent. Anything can be a source: a mention, a comment, an email, a file changing, a finished job.

An event has:
- **kind**, named by the add-on, such as `discord.mention` or `email.received`
- **id**, so the same event never wakes an agent twice
- **from**: a stable ID and a display name. Rules match on the ID.
- **content**: text and attachments
- **reply_to**: where an answer should go, if there is one

Each profile has its own rules:
```toml
[heartbeat]
every = "2h"
message = "Free time. Do whatever you like."

[[wake]]
on = "discord.mention"
message = "Someone mentioned you."

[[wake]]
on = "email.received"
from = ["friend@example.com"]
message = "You have mail."
at_most_every = "10m"   # events in between arrive together
```

- If the agent is busy, the event reaches it mid-turn where the engine allows, otherwise right after.
- Chameleon passes on who sent an event and what it says. How the agent treats messages from other people is up to the user, in their own standing instructions (`SOUL.md` or the wake message). Chameleon adds no rules of its own.
- A source that stops working says so in the GUI.

## Linux and Windows
Both are supported from the first release, and automatic builds test both from the start.
- **Secrets:** Secret Service on Linux, Credential Manager on Windows.
- **Shell tool:** bash on Linux. Windows needs a choice between PowerShell and Git Bash; check what each engine expects.
- **Background daemon:** systemd user service on Linux, start at login on Windows.
- **Paths:** always built in code from the user's home folder, never hardcoded.

## Profiles
```
~/chameleon/
  config.toml
  themes/  panels/  addons/
  profiles/<agent>/
    profile.toml     engine, model, permissions, enabled add-ons
    SOUL.md          who they are
    memory/          MEMORY.md (always loaded) + archive/ (searched when needed)
    skills/
    keepsakes/       optional
    transcripts/     optional
    logs/
```
Secrets live in the system keyring, never in a profile. pi keeps its own login file, which must also stay outside profiles.

### Keepsakes
A place for things the agent wants to hold on to: pictures, moments, letters.
- Turned on or off at setup, like transcripts.
- The agent chooses what goes in. Each item is a file plus a small note: date, who was there, why it mattered.
- Separate from memory. It isn't loaded into every chat, and never auto-summarized or auto-cleaned.
- The GUI shows it as a scrapbook. **(proposed)**

### Setup steps
1. Name, picture, personality (or start blank)
2. How to connect, and which model
3. Memory: simple file, file + archive, or none
4. Save transcripts?
5. Give them a keepsakes folder?
6. What they can touch: folders, shell, ask first or not
7. Heartbeat: how often and what it says, or off
8. Add-ons (skippable)

Only 1 and 2 are required. Everything can be changed later.

## Add-ons
An add-on is a folder with an `addon.toml` that says what it adds and which permissions it wants. It can contain any of:
- **skills**: markdown files
- **tools**: an MCP server, in any language
- **connectors**: a program that sends events in and carries replies out, such as Discord
- **panels and themes**: config files

Connectors run as separate programs, so one crashing can't take down an agent.

**The builder skill** ships with Chameleon. When you need something that doesn't exist, you open it and your agent helps make the add-on: it asks what you want, starts from a template, tests it, and shows you the code and permissions before turning it on.

## GUI (Tauri: Rust behind, web UI in front)
- **Theme:** one file with colours, corner radius, fonts and spacing.
- **Panels:** config files. A button can run a command, send a prompt or open a skill.
- **Monitors:** status, model, context size, cache hits, last error, next heartbeat. Shown where the engine reports them.
- Agents keep running when the window is closed.

## Repo
```
crates/
  core/       profiles, config, secrets, memory, keepsakes
  engine/     shared engine interface, with one translator per engine
  daemon/     keeps agents running, heartbeats, event rules
  addons/     loads add-ons, checks permissions
app/          GUI
addons/       official add-ons (discord/ first)
skills/       shipped skills (addon-builder/)
docs/
```

## Lessons from Hermes
- Match chats by ID, never by nickname or channel name.
- Restarting one agent never touches another.
- Use long prompt caching where offered, and show cache hits.
- Each profile has its own log level, and it works.
- A failed heartbeat says so loudly.
- Compaction points to the full history if transcripts are on.
- No automatic memory editing by default.

## Build order
1. **Engine test:** a small terminal program that chats through pi (API and local) and all three official apps, on Linux and then Windows. This tests the riskiest idea first.
2. **Profiles + setup**, including memory, transcripts and keepsakes
3. **GUI:** chat, themes, panels, monitors
4. **Add-ons + the builder skill**
5. **Discord**, the first real test of the add-on system
6. **Public release**

## Licence
MIT, same as pi.

## Open questions
- Bundle pi, or download it during setup?
- PowerShell or Git Bash for the Windows shell tool?
