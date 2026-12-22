# Chameleon design (draft 7, 21 Dec 2026)

A public, open agent harness. Bare bones by default, does the basics well, and is easy to add anything to.

Status: build steps 1 to 3 work, and most of 4; see the [README](README.md). Anything marked *planned* doesn't exist yet. Items marked **(proposed)** haven't been agreed yet.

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

**Agents only get the tools the user gave them.** Official apps can bring their own. Codex adds every app connected to the user's ChatGPT account, so Chameleon turns those off, along with Codex's shell and the user's other MCP servers. Check what an engine really gives an agent whenever one is added or updated.

**pi never gets a Claude plan login.** pi can sign in to one itself, but Anthropic doesn't allow other apps to do that. Chameleon doesn't offer it, and refuses a Claude plan token given as an API key.

**What Claude Code adds.** Chameleon replaces Claude Code's system prompt with the agent's own. Claude Code still adds one line saying it's a Claude agent, a short note about the computer and model, and the user's email address. Seen in its real requests on 21 Dec 2026 (version 2.1.322); no single setting removes the email. The agent is told to keep it private. Agents on an API key through pi don't get it.

**Leaving the email out, by hand.** The email comes from the account details Claude Code saves at sign-in. A test with a made-up token had no email when Claude Code used its own empty folder (`CLAUDE_CONFIG_DIR`) and a token from `claude setup-token` (`CLAUDE_CODE_OAUTH_TOKEN`). Not yet tried with a real one. Users can set both themselves before `chameleon start`; the login service doesn't pass them on. Chameleon must not ask for, store or pass around that token itself, because Anthropic doesn't let other apps hold plan logins.

**Watch out for bare mode.** Anthropic's docs say `--bare` will become the default for `claude -p`, which is how Chameleon runs it. Bare mode ignores plan logins. Check this whenever Claude Code updates.

**The tradeoff:** official apps bring their own additions, compaction and caching, so Chameleon has less control there than with pi. The GUI should show what each engine supports instead of pretending they're all the same.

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
Both are supported from the first release. Automatic builds that test both are *planned*; until then only Linux has been tried.
- **Secrets:** Secret Service on Linux, Credential Manager on Windows.
- **Shell tool:** bash on Linux. Windows needs a choice between PowerShell and Git Bash; check what each engine expects.
- **Background daemon:** always runs as the user, because it needs their keyring and logins.
  - Linux: systemd, OpenRC, dinit or runit (with turnstile). Anything else uses the desktop's autostart, which doesn't restart it after a crash.
  - Windows: a startup entry, not a Windows service, which couldn't reach the user's logins.
- **Paths:** always built in code from the user's home folder, never hardcoded.

## Profiles
```
~/chameleon/
  config.toml        the user's own words for "agent"
  theme.toml         how the window looks
  panels/  addons/   planned
  profiles/<agent>/
    profile.toml     engine, model, permissions, enabled add-ons
    SOUL.md          who they are
    memory/          MEMORY.md (always loaded) + archive/ (searched when needed)
    keepsakes/       optional
    transcripts/     on unless turned off
    usage.json       lifetime tokens
    skills/  logs/   planned
```
Secrets live in the system keyring, never in a profile. pi keeps its own login file, which must also stay outside profiles.

### Keepsakes
A place for things the agent wants to hold on to: pictures, moments, letters.
- Turned on or off at setup, like transcripts.
- The agent chooses what goes in. Each item is a small folder: a note (date, who was there, why it mattered), plus any words or file they kept.
- Separate from memory. It isn't loaded into every chat, and never auto-summarized or auto-cleaned.
- The GUI shows it as a scrapbook. **(proposed)**

### Setup steps
In the window it's a wizard with one question per page. The choices that shape an agent most come first.
1. The look (first time only)
2. Memory: notes and an archive, just notes, or none. A full record of every chat (on by default) and a keepsakes folder are ticks on the same page.
3. What they run on, and the address or key if it needs one
4. Which model, from the engine's own list. Typing a name is only for models that aren't listed.
5. What they can touch: folders, shell, ask first or not
6. Name, picture, and what they call the user
7. Personality, or blank
8. Heartbeat: how often and what it says, or off
9. A page with every answer, where each one can be changed

Only a name and something to run on are required. The model, heartbeat, cache time, permissions and personality can be changed later in the window, and everything else in `profile.toml`.

*Planned:* add-ons as a page here, more memory presets, and a helper that works out a memory setup with the user instead of them picking one.

## Add-ons
An add-on is a folder with an `addon.toml` that says what it adds and which permissions it wants. It can contain any of:
- **skills**: markdown files
- **tools**: an MCP server, in any language
- **connectors**: a program that sends events in and carries replies out, such as Discord
- **panels and themes**: config files

Connectors run as separate programs, so one crashing can't take down an agent.

**The builder skill** *(planned)* ships with Chameleon. When you need something that doesn't exist, you open it and your agent helps make the add-on: it asks what you want, starts from a template, tests it, and shows you the code and permissions before turning it on. It can also start from another open-source project: point it at one and say "I want this from that". It checks the licence first.

## GUI (Tauri: Rust behind, web UI in front)
- **Theme:** one file with colours, corner radius, fonts and text size.
- **Settings menu:** the look, starting at login, and the user's own word for "agent", used in the window and the terminal.
- **Panels** *(planned)*: config files. A button can run a command, send a prompt or open a skill.
- **Programs panel** *(planned)*: programs the user picks, such as a game client an agent plays through, each with on, off and whether it's really running.
- **Monitors:** status, model, context size, cache hits, lifetime tokens, last error, next heartbeat. Shown where the engine reports them. Any setting shown there can be changed there.
- **Cache time:** 1 hour by default, or 5 minutes. Works with Claude Code and API providers that support it. Codex, Antigravity and local servers decide for themselves, and the monitor says so.
- Agents keep running when the window is closed.

## Repo
```
crates/
  core/       profiles, config, secrets, memory, keepsakes
  cli/        the `chameleon` command: setup and chat in the terminal
  engine/     shared engine interface, with one translator per engine
  daemon/     keeps agents running, heartbeats, event rules
app/          GUI: src/ is the window's Rust side, ui/ is the page
```
*Planned:* `crates/addons/` (loads add-ons, checks permissions), `addons/` (official ones, `discord/` first) and `skills/` (shipped ones, `addon-builder/`).

## Lessons from Hermes
- Match chats by ID, never by nickname or channel name.
- Restarting one agent never touches another.
- Use long prompt caching where offered, and show cache hits.
- Each profile has its own log level, and it works.
- A failed heartbeat says so loudly.
- Compaction points to the full history if transcripts are on.
- No automatic memory editing by default.

## Build order
1. **Engine test:** done on Linux with Claude Code, Codex and pi. Still to try: Antigravity, API keys and Windows.
2. **Profiles + setup**, including memory, transcripts and keepsakes: done in the terminal. Setup doesn't ask about add-ons until those exist.
3. **Daemon + access:** done on Linux with Claude Code and Codex. Agents keep running, have heartbeats, and only touch what the user allowed (folders, shell, ask first or not). Still to try on real systems: OpenRC, dinit, runit, desktop autostart and Windows.
4. **GUI:** works on Linux: the wizard, chat, the settings menu, themes, and a side panel where an agent's settings can be changed. Still to do: the programs panel, custom panels and buttons, links in messages, and trying it on Windows.
5. **Add-ons + the builder skill**, including events that wake an agent
6. **Discord**, the first real test of the add-on system
7. **Public release**

## Licence
MIT, same as pi.

## Open questions
- Bundle pi, or download it during setup?
- PowerShell or Git Bash for the Windows shell tool?
