# Where things are

Agents live in `~/chameleon/profiles/`, or in the folder set by `CHAMELEON_HOME`. An empty folder there gives you a fresh start and leaves your agents alone.
```
profile.toml    settings
SOUL.md         who they are
prompt/         your words in place of Chameleon's, if you changed any
memory/         MEMORY.md, which they always see, and archive/, which they can search
workspace/      their own folder: art, projects, whatever they make
keepsakes/      things they chose to keep
transcripts/    one file per chat
home/           their home folder, if they work in a container
addons/         what their add-ons keep
skills/         skills only they have
missed/         what happened without waking them
usage.json      how many tokens they've used in total
```
Next to `profiles/`, `projects/` has your projects and what was said in them, `addons/` and `skills/` are shared by everyone, `theme.toml` is how the window looks, `config.toml` is about you, `keys.toml` says who can use which of your keys, and `programs.toml` lists your programs:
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

You can read and edit all of it. Keys are in your system keyring or [the vault](keys.md), not here.

On Linux, the window also adds itself to your app menu, so it has an icon: `applications/chameleon-app.desktop` and `icons/hicolor/scalable/apps/chameleon.svg` in `~/.local/share/`.
