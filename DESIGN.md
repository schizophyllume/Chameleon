# Chameleon design (draft 9, 21 Dec 2026)

A public, open agent harness. Bare bones by default, does the basics well, and is easy to add anything to.

Status: build steps 1 to 3 work, and most of 4 and 5; see the [README](README.md). Anything marked *planned* doesn't exist yet. Items marked **(proposed)** haven't been agreed yet.

## Goals
1. Bare minimum by default. Anything not everyone needs is an add-on.
2. Works with Codex, Claude Code and Antigravity logins, any API provider or reseller, and local models.
3. A very customizable GUI: colours, corners, fonts, side panels, custom buttons, agent monitors.
4. Every agent has their own tidy profile folder, made by a friendly setup.
5. If an add-on doesn't exist, your agent can help you make it.
6. The repo stays organized.
7. Runs on Linux, Mac and Windows.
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
| GUI + themes | projects: Claude Code or Codex in a folder (built in, off by default) |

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
- Running it in a product means agreeing to Anthropic's [Commercial Terms](https://www.anthropic.com/legal/commercial-terms). As read 21 Dec 2026, they allow powering a product (A.1), forbid building a competing one (D.4), and require telling users that answers can be wrong (D.3).

**Agents only get the tools the user gave them.** Official apps can bring their own. Codex adds every app connected to the user's ChatGPT account, so Chameleon turns those off, along with Codex's shell and the user's other MCP servers. Check what an engine really gives an agent whenever one is added or updated.

**pi never gets a Claude plan login.** pi can sign in to one itself, but Anthropic doesn't allow other apps to do that. Chameleon doesn't offer it, and refuses a Claude plan token given as an API key.

**What Claude Code adds.** Chameleon replaces Claude Code's system prompt with the agent's own. Claude Code still adds one line saying it's a Claude agent, a short note about the computer and model, and the user's email address. Seen in its real requests on 21 Dec 2026 (version 2.1.354); no single setting removes the email. The agent is told to keep it private. Agents on an API key through pi don't get it. Claude Code's own memory is turned off, because it goes by folder and could give an agent notes about the user's work.

**What Codex adds.** By default it tells agents they're Codex, a coding agent, in about 22,000 letters, and lets them start sub-agents. Chameleon puts the agent's own instructions in place of that and turns sub-agents off. What's left is a short note about the computer. Seen in what version 0.162.1 sends, 21 Dec 2026.

**What they're told** is a page at the end of the wizard and in an agent's settings. It lists every part in the order the agent reads it, and says whose words it is. The user can edit Chameleon's parts; `{date}` and `{time}` get filled in. Each of Chameleon's tools can be turned off there. A tool that's off is refused right away, even in a chat that's going, and later chats don't mention it. What the engine adds is shown too, copied from its real requests into [added.rs](crates/core/src/added.rs), so check that file when an engine updates. Antigravity's part can't be seen.

**Leaving the email out, by hand.** The email comes from the account details Claude Code saves at sign-in. A test with a made-up token had no email when Claude Code used its own empty folder (`CLAUDE_CONFIG_DIR`) and a token from `claude setup-token` (`CLAUDE_CODE_OAUTH_TOKEN`). Not yet tried with a real one. Users can set both themselves before `chameleon start`; the login service doesn't pass them on. Chameleon must not ask for, store or pass around that token itself, because Anthropic doesn't let other apps hold plan logins.

**Watch out for bare mode.** Anthropic's docs say `--bare` will become the default for `claude -p`, which is how Chameleon runs it. Bare mode ignores plan logins. Check this whenever Claude Code updates.

**The tradeoff:** official apps bring their own additions, compaction and caching, so Chameleon has less control there than with pi. The GUI should show what each engine supports instead of pretending they're all the same.

Memory, keepsakes and add-on tools are offered to agents through MCP, so one version should work with both kinds of engine.

## Waking up
Two things can wake an agent: a timer or an event. Both are core and go through the same path.

### Heartbeat (timer)
- The user sets how often, and writes the message the agent gets.
- Runs in the daemon, so it works with every engine, with the GUI closed and with no add-ons.
- The user can let the agent rewrite the message, or choose when the next one is.
- Belongs to the agent, not a chat session. Starting a new session or renaming something can't stop it.
- The agent can choose to do nothing.
- If one fails, it's logged as a warning and shown in the GUI. The next one still happens.
- The GUI shows the last one, its result and the next one.

### Events
Core doesn't know what Discord, X or email are. An add-on or script sends an event in [one shared format](docs/addons.md#connectors), and the user's rules decide whether it wakes the agent. The agent's reply goes back to whoever sent it, if the event says where.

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
settle = "30s"          # waits for this much quiet
at_most_every = "10m"   # events in between arrive together
quiet = { from = "23:00", to = "08:00", except = ["friend@example.com"] }
```

- Each conversation wakes them once, with everything that's waiting in it. A rule can also wait until a burst goes quiet, for ten times that wait at most.
- More from the same place joins the reply they're on, and so does what the user says in a chat with them. With Claude Code, what they were writing stops and they read it straight away, up to 3 times a reply so a busy channel can't keep them from finishing. If they're using a tool, or with Codex and pi, they read it as soon as that tool or reply is done. Antigravity has no way to do this, so there it waits. From anywhere else, it waits for its own turn, so an answer can't go to the wrong place.
- Rules can have quiet hours, with people who still get through. What comes then wakes them after.
- A rule about certain people comes before one about everyone.
- The agent is told their rules when a chat starts, and which one woke them. They can suggest one, and it only counts if the user says yes.
- What no rule wants is kept, unless the user turns that off. The latest 50 of each kind are shown to the agent next time they're up, and they can look up the rest.
- Chameleon passes on who sent an event and what it says. How the agent treats messages from other people is up to the user, in their own standing instructions (`SOUL.md` or the wake message). Chameleon adds no rules of its own.
- A source that stops working is started again, and the GUI says why it stopped.

## Linux, Mac and Windows
Automatic builds that test all three are *planned* (`.github/workflows/mac.yml` is the first); until then only Linux has been tried.
- **Secrets:** Secret Service on Linux, Keychain on a Mac, Credential Manager on Windows.
- **Shell tool:** bash on Linux and Mac. PowerShell on Windows for now.
- **Background daemon:** always runs as the user, because it needs their keyring and logins.
  - Linux: systemd, OpenRC, dinit or runit (with turnstile). Anything else uses the desktop's autostart, which doesn't restart it after a crash. Only systemd has been tried on a real system.
  - Mac: launchd, as an agent of the user's. It restarts Chameleon after a crash, but not after it was asked to stop.
  - Windows: a startup entry, not a Windows service, which couldn't reach the user's logins.
- **Paths:** always built in code from the user's home folder, never hardcoded.

## Profiles
```
~/chameleon/
  config.toml        the user's name, pronouns and own words for "agent" and "user", and whether projects are on
  theme.toml         how the window looks
  programs.toml      programs to turn on and off
  addons/  skills/   shared by every agent, once turned on for them
  engines/           pi, if Chameleon installed it
  panels/            planned
  projects/<project>/
    project.toml     its folder, and what the next session starts with
    <session>/       session.toml, chat.jsonl and usage.json
  profiles/<agent>/
    profile.toml     engine, model, permissions, add-ons, what wakes them
    SOUL.md          who they are
    prompt/          the user's words in place of Chameleon's, a file per part
    memory/          MEMORY.md (always loaded) + archive/ (searched when needed)
    workspace/       their own folder, where their paths and commands start
    keepsakes/       optional
    transcripts/     on unless turned off
    usage.json       lifetime tokens
    home/            their home folder in a container
    addons/          what their add-ons keep
    skills/          only theirs
    missed/          what didn't wake them, a file per day
```
Secrets live in the system keyring, never in a profile. The user's own keys for agents can go in [the vault](docs/keys.md) instead: a service under another account that sends requests with a key, and never gives one back. It has to be another account, because anything that runs as the user can ask their keyring. pi keeps its own login file, which must also stay outside profiles.

### Memory
The agent decides what goes in, with their own tools. It's plain files, so the user can edit it too. The agent is told what changed with the next message, including when a helper or another program did it.

**Background review** is off by default. When it's on, a copy of the agent reads each chat once it's been quiet for 10 minutes or a new one starts, and saves what they missed. The copy only has the memory tools. The user and the agent are both shown every change. It needs the full record and the built-in memory. With it off, the agent is told that their memory is up to them.

### Keepsakes
A place for things the agent wants to hold on to: pictures, moments, letters.
- Turned on or off at setup, like transcripts.
- The agent chooses what goes in. Each item is a small folder: a note (date, who was there, why it mattered), plus any words or file they kept.
- Separate from memory. It isn't loaded into every chat, and never auto-summarized or auto-cleaned.
- The GUI shows it as a scrapbook. **(proposed)**

### Setup steps
In the window it's a wizard with one question per page. The choices that shape an agent most come first.
1. First time only: the look, what they're agreeing to (`TERMS` in [config.rs](crates/core/src/config.rs)), then the user's name and pronouns, and whether to show the Projects tab
2. Memory: notes and an archive, just notes, none, or custom, which a helper builds. Under it: the full record, whether the agent can see it, background review, and keepsakes.
3. What they run on, and the address or key if it needs one
4. Which model, from the engine's own list. Typing a name is only for models that aren't listed.
5. What they can touch: a container, everything, or trust; commands; ask first never, for risky ones, or always
6. Who they are: name, pronouns, picture and personality (written, from a file, or blank), and whether they can edit it and their pronouns (on by default). The name and pronouns can be left for them to choose; their folder keeps the name it started with (`new-agent`). Or import an existing agent: a helper brings their personality, notes, chats and keepsakes in from another app's folder or a zip.
7. Add-ons and skills
8. Heartbeat
9. What else can wake them
10. What they're told
11. A page with every answer, where each one can be changed

If something needs installing or signing in to, a page for it comes right after the choice that needs it.

## Installing
Chameleon installs what an agent needs, after saying what it is and where it's from: the official installers for Claude Code, Codex and Antigravity, pi from its GitHub release (checked against its published hash), and Podman from the system's own package manager. The window says when one of the official apps has a newer version, and updates it with that app's own updater if the user agrees.

## Containers
- One per agent, with Podman or Docker, running only while a command does. What an agent installs in it stays.
- It has the folders the user added, the agent's own home, and the internet. Files Chameleon was given are read-only.
- All tools come from Chameleon, so the container and "ask first" work the same with every engine. There are two exceptions: Antigravity's own tools can't be turned off, and the web tools are the engine's.
- **Ask first** can be never, risky ones or always. It's a second opinion, not a wall. Risky ones are found in one of two ways:
  - **Claude Code's auto mode**, when the model supports it. It only refuses, so its hooks call a hidden tool ([check.rs](crates/daemon/src/check.rs)) that asks the user, and a yes lets that one call through. Its tokens aren't in the lifetime total, because Claude Code doesn't report them.
  - **[judge.rs](crates/daemon/src/judge.rs)** for everything else: a separate model with no tools for each action. Only a plain "SAFE" goes through; a failure, a long action or any other answer asks the user.
  - Codex has a check like Claude Code's (`auto_review`). It judged well when tried on 21 Dec 2026, but it can't wait for the user's answer, and Codex marks it unstable.
- "Just trust" is only an instruction, and everything the user sees about it says so.

## Add-ons
A folder with an `addon.toml`; [docs/addons.md](docs/addons.md) has the format. It can have **tools** (an MCP server), a **connector** (events in, replies out), commands to run at the **start** of a chat and **after** each reply, and **skills**. A custom memory is an add-on too.

- They run as the user, outside any container. The user sees every command before turning one on.
- Each part is a separate program, so one crashing can't take down an agent.
- They can ask for settings. Answers are in `profile.toml`, and secrets in the keyring, with a new entry each time one is saved. The profile only names the entry, so it's safe to share, and two agents never use each other's.
- An add-on's `setup` checks the answers while the user is still filling them in, and finds what there is to pick from, so nobody has to look up a channel's ID.
- New tools and skills arrive with the next message, in the same chat ([reload.rs](crates/daemon/src/reload.rs)). Claude Code and pi ask for the tools again when they change. Codex and Antigravity only ask when a chat starts, so they have a tool that passes a call on to anything newer.
- The web is off until the user turns it on under Tools. It's Claude Code's or Codex's own, so it runs outside any container and Chameleon can't ask first. With "only risky ones", Claude Code's own check still looks at it. The engine starts again for a change, in the same chat.
- Reload starts an agent's add-ons again, for what Chameleon can't notice by itself, such as a change deep inside one.
- The background part and the window notice when their own program was replaced, and the window offers to restart both.
- *Planned:* panels, themes, and a community list under Browse.
- Official ones are built into `chameleon` and run as `chameleon addon run ID`, so there's nothing else to install. A folder with the same ID in `addons/` takes the place of one.

**Discord** keeps one connection open and picks up where it left off if it drops. It shows "typing..." while a reply is on its way, except while a question waits for the user. That question goes to the user as a DM with buttons, if their ID is filled in. It's an embed from "Chameleon", because the account is the agent's and these aren't their words. Discord says who pressed, so nobody else can answer, and the agent can't edit the question. In the channel it only says that they're waiting, and after a failed reply only that it failed, once an hour at most. What they say before using a tool is sent at once, because the tool can take half an hour. They can edit and delete messages, but only their own: the add-on checks, since Discord would let a moderator bot delete anyone's. Where they only hear mentions, one brings what was said there since the last, up to 20 messages, from people who can talk to them. What's said while Chameleon is off isn't fetched later, but they can read back. Files they send are checked against the folders they can use, because the add-on runs outside the container. After 20 bot messages in a row in one channel, it stops passing bots on there until a person speaks or an hour goes by, so two bots can't answer each other for ever.

**X** looks for mentions every two minutes, because being told about them needs a public server. X only charges for what's new. Its logins can be swapped once, so everything that uses one takes turns. An answer goes through the `post` tool, not as a reply: it's public, short and costs money, so it should be on purpose.

**Network** has general tools (find, web request, raw message, wake a computer) and a skill for each brand's details. Every address is checked in the program itself: private ones only, not this computer, no redirects and no proxy. It doesn't check certificates, because devices sign their own.

**Helpers** are ordinary agents with one job and their own instructions in [helpers/](helpers): build a memory, make an add-on, or import from another app. Pointed at another open-source project, they check its licence first. They always ask before each change and before turning something on. An import helper can also make add-ons, but can only change notes and add-ons, and add what's said yes to. It has no shell, asks for any folder it wasn't given, and can't open files that usually hold keys. An add-on it writes runs as the user once they say yes, so that yes is what protects them.

A helper can get another one for the same agent, with a brief the user sees and says yes to. The other one reports back once, so two can't keep each other going. What helpers are told is brought up to date when Chameleon starts, unless the user changed it.

**Yes to all:** one yes can cover every question of its kind, such as commands, until a new chat. In "only risky ones" it covers the risky ones too. The side panel shows what's covered and takes it back.

## GUI (Tauri: Rust behind, web UI in front)
- **Theme:** one file with colours, corner radius, fonts and text size.
- **Settings menu:** the look, the user's name and pronouns, programs, starting at login, and their own words for "agent" and "user". The first is used in the window and the terminal, and both in what Chameleon tells agents. What anyone else wrote stays as it is.
- **Pronouns:** "they" for every agent, unless the user picks others. Sentences in the window are written with "they", and `refer` in [say.js](app/ui/say.js) changes them.
- **Panels** *(planned)*: config files. A button can run a command, send a prompt or open a skill.
- **Programs:** switches beside the agents for programs the user adds, such as a game client an agent plays through. Each is a systemd service or a command. The state shown is always looked up, never assumed from the last click. They belong to the user, so they keep running when Chameleon stops. Agents can't switch them yet.
- **Projects:** a tab for coding sessions that aren't agents. They get none of Chameleon's instructions, tools or memory, because the engines already have their own. Chameleon passes on the engine's questions and the user's answers. A quiet session stops after 30 minutes and picks up where it was at the next message. *Planned:* **Keep**, which lets a session choose a name and become an agent.
- **Agents that steer sessions:** off until the user turns it on under what the agent can touch. They start sessions, answer them, read them and stop them, with no limit on how many or for how long. They hear back when each one finishes, and their reply goes where they were asked for it. A session goes by its project's own permissions, never the agent's, and runs outside any container. Its questions go to the user, through the same add-on if it was asked for there. A yes to all covers that session, never the agent. Sessions go on when the agent is stopped. If Chameleon stops, the agent is told what was cut off. An agent can't add a project or change what one may do, unless their files or commands reach Chameleon's own folder.
- **Asleep:** the user can put an agent to sleep instead of deleting them. They finish what they're saying, then nothing runs: no heartbeats, events, add-ons or background review. Everything stays on disk until the user wakes them.
- **Monitors:** status, model, context size, cache hits, lifetime tokens, last error, next heartbeat. Shown where the engine reports them. Any setting shown there can be changed there. The context size is the engine's own count, and Antigravity doesn't give one.
- **Usage limits:** how much of the user's Claude and Codex plans is used, under the list, if they turn it on. The engines are asked every five minutes, in a way that costs nothing and leaves their logins alone.
- **Cache time:** 1 hour by default, or 5 minutes. Works with Claude Code and API providers that support it. Codex, Antigravity and local servers decide for themselves, and the monitor says so.
- **Past chats:** every chat with a record can be read again and carried on with, and a restart carries on with the last one. The engine keeps its own copy for that (Claude Code deletes one that's been left for 30 days), and deleting the agent deletes those too. Without the full record, or with Antigravity, a chat ends when the engine does.
- Agents keep running when the window is closed.

## Repo
```
crates/
  addon/      what the add-ons that come with Chameleon share
  core/       profiles, config, secrets, memory, keepsakes
  vault/      keys that agents can use but not read
  cli/        the `chameleon` command: setup and chat in the terminal
  engine/     shared engine interface, with one translator per engine
  daemon/     keeps agents running, heartbeats, events, add-ons, containers, installing
app/          GUI: src/ is the window's Rust side, ui/ is the page
addons/       the add-ons that come with Chameleon, off by default
docs/         making add-ons, changing Chameleon, and where files are
helpers/      what helpers, background review and the check for risky commands are told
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
1. **Engine test:** done on Linux with Claude Code, Codex and pi. Still to try: Antigravity, API keys and Windows.
2. **Profiles + setup**, including memory, transcripts and keepsakes: done.
3. **Daemon + access:** done on Linux with Claude Code and Codex. Agents keep running, have heartbeats, and work in a container if the user wants. Still to try on real systems: OpenRC, dinit, runit, desktop autostart and Windows.
4. **GUI:** works on Linux: the wizard, chat, the settings menu, themes, a side panel that shows what the user picks, each agent's settings on right-click or Manage, switches for programs, and projects. Still to do: custom panels and buttons, links in messages, and trying it on Windows.
5. **Add-ons + helpers**, including events that wake an agent: works on Linux with Claude Code.
6. **Discord and X:** done, and tried against pretend servers. Still to try with real accounts.
7. **Public release**

## Licence
MIT, same as pi.

## Open questions
- PowerShell or Git Bash for the Windows shell tool? PowerShell for now.
