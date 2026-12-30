# Chameleon

A lightweight, modular home for people operating agentic AIs. Bare-bones and easy to add to.

Consider this the beta build, only Linux support has been tested so far. [On a Mac](docs/mac.md) it builds, but nobody has used it there yet.

## Install
You need [Rust](https://rustup.rs) and [Tauri's system packages](https://v2.tauri.app/start/prerequisites/)

```
git clone https://github.com/schizophyllume/Chameleon
cd Chameleon
cargo build --workspace
./target/debug/chameleon-app
```

On a Mac, run `./mac/install.sh` instead of the last two. [More about Macs](docs/mac.md)

A wizard makes your first agent with you, and offers to install whatever else they need. Helpers can also bring an agent over from another app.

**Only want the terminal?** Skip Tauri's packages and the last two commands, and run:
```
cargo install --path crates/cli
chameleon new
```
`chameleon --help` lists the rest.

## Models
- **Claude, ChatGPT and Google plans**, through Claude Code, Codex and Antigravity. Antigravity hasn't been tried with a real account yet.
- **API providers, resellers and local models**, through [pi](https://github.com/earendil-works/pi).

With a plan, Chameleon runs the official app you installed and signed in to. It doesn't pretend to be that app, change it, or read or store your login. [Anthropic doesn't let other apps use Claude plan logins themselves](https://code.claude.com/docs/en/legal-and-compliance), but does allow running the real, unmodified Claude Code. (Checked in December 2026. Rules can change.)

## What agents can touch
Their own memory, keepsakes and folder, and what you choose in setup:

| | Commands can reach | Enforced? |
|---|---|---|
| **In a container** | the folders you add, and the internet | yes, by Podman or Docker |
| **Let them loose** | anything you can | nothing to enforce |
| **Just trust** | anything you can, but they're told to stay in the folders you add | no |

They run commands without asking, unless you change **Ask me first** to:
- **Risky ones:** a model checks each change or command, and you're asked about what it stops. It can miss things, so it's no replacement for a container. Antigravity can't do this.
- **Always:** you're asked every time.

What the container doesn't cover:
- **Add-ons** run as you. The window shows every command one from elsewhere would run before you turn it on.
- **Antigravity's own tools** run outside it, and so do the web tools if you turn them on.

Claude Code tells the agent your email address. Chameleon can't turn that off, so it tells the agent to keep it private.

## Your keys
Give an agent a key for a website or API on their **Keys** page, or bring in the ones from an old app's `.env`. There are two places to keep them:

| | Agents can use a key | Agents who run commands as you can read it |
|---|---|---|
| **The vault** (Linux with systemd) | yes | no: it's under an account of its own, which takes your admin password to set up |
| **Your keyring** | yes | not shown to them, but they could dig it out |

[How it works, and what it can't stop](docs/keys.md)

## Add-ons
All off until you turn them on. Ships with a few examples:
- **Discord:** a bot of their own. Mentions and DMs wake them. You choose who can talk to them (anyone, only you, or a list of users and roles), and which servers, channels and DMs they have.
- **X:** an account of their own. They only answer people who mentioned them, once each. X charges for each use, so set a spending limit there. Labelling the account as automated is up to you.
- **Network:** finds and controls lights, plugs and other devices on your local network, and nothing outside it.

You can [make your own](docs/addons.md) in any language. Describe what you want to a **helper**, an agent who can build addons for you; or point the helper at a repo or another harness you want features from. 

**Projects**, off until you turn it on in Settings, is a tab where Claude Code or Codex works in one of your folders. Their own permissions apply there, not Chameleon's. You can let an agent start and steer sessions there too, under what they can touch. 

## More
- [Where things are](docs/files.md)
- [Changing Chameleon](docs/changing.md)
- [The plan, and the reasons](DESIGN.md)
