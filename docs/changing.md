# Changing Chameleon

[DESIGN.md](../DESIGN.md) explains the parts and why they're split that way. The files to change for:
- **A tool:** list it and handle it in [daemon/src/tools.rs](../crates/daemon/src/tools.rs). Tools that ask the user first go in the first `match` in `call`.
- **An add-on or skill:** no need to change Chameleon. See [docs/addons.md](addons.md).
- **An add-on that comes with Chameleon:** its own folder in [addons](../addons), then `OFFICIAL` in [core/src/addons.rs](../crates/core/src/addons.rs) and `addon run` in [cli/src/main.rs](../crates/cli/src/main.rs).
- **What an agent is told:** [core/src/instructions.rs](../crates/core/src/instructions.rs), and [core/src/added.rs](../crates/core/src/added.rs) for what the engines add.
- **What a helper, background review or the check for risky commands is told:** [helpers/](../helpers).
- **Something to install:** [daemon/src/install.rs](../crates/daemon/src/install.rs).
- **Which apps old chats can come from:** [core/src/oldchats.rs](../crates/core/src/oldchats.rs). It knows exports from ChatGPT, Claude, Hermes and Discord, and what Claude Code and Codex save. Not databases, and not the pictures in chats.
- **An agent setting:** [core/src/profile.rs](../crates/core/src/profile.rs), then where it's asked: [cli/src/setup.rs](../crates/cli/src/setup.rs), and [wizard.js](../app/ui/wizard.js) and [agent.js](../app/ui/agent.js) for the window. [side.js](../app/ui/side.js) sums it up in the side panel.
- **Your keys:** [core/src/userkeys.rs](../crates/core/src/userkeys.rs) says who can use which, [vault](../crates/vault) keeps them and sends with them, and [daemon/src/door.rs](../crates/daemon/src/door.rs) is the address that scripts use. If what the vault is asked changes, raise `VERSION`, so people are told to update theirs.
- **How agents steer sessions in projects:** [daemon/src/drive.rs](../crates/daemon/src/drive.rs).
- **An engine:** its own file in [engine/src](../crates/engine/src) that implements `Protocol`, then `Engine` in [lib.rs](../crates/engine/src/lib.rs), `EngineSettings` in [core/src/profile.rs](../crates/core/src/profile.rs), [daemon/src/models.rs](../crates/daemon/src/models.rs), both setups above, and [app/src/main.rs](../app/src/main.rs).
- **Usage limits:** [engine/src/limits.rs](../crates/engine/src/limits.rs) asks each engine, and [limits.js](../app/ui/limits.js) shows them.
- **The window:** plain HTML, CSS and JavaScript in [app/ui](../app/ui), with nothing to compile it with. The wizard's questions are a list in [wizard.js](../app/ui/wizard.js), and the settings menu's sections are a list in [settings.js](../app/ui/settings.js).

## Tests
```
cargo test
cargo test -p chameleon-app
```
