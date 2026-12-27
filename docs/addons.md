# Making an add-on

An add-on is a folder with an `addon.toml`. It can be written in any language.

```toml
name = "Doorbell"
about = "Tells them when someone's at the door"

# All of these are optional.
events = ["doorbell.rang"]     # what it can wake an agent for, see Connectors
connector = "python3 watch.py" # keeps running: prints events, reads replies
tools = "python3 tools.py"     # an MCP server, over stdin and stdout
shows_replying = false         # see Connectors
replies_in_parts = false       # see Connectors
takes_questions = false        # see Connectors
start = "python3 recall.py"    # runs before each new chat; the agent is told what it prints
after = "python3 save.py"      # runs after each reply, and reads it
setup = "python3 setup.py"     # checks the settings, see Settings
replaces_memory = false        # true turns off the built-in memory
```

A `skills/` folder in it can hold skills: `skills/NAME/SKILL.md`, starting with
```
---
description: when to use it
---
```

## How commands run
In the add-on's folder, with bash (PowerShell on Windows), **as the user, with everything the user can reach**. Each agent that has the add-on on gets their own copy running. They get:
- `CHAMELEON_AGENT`: the agent's ID
- `CHAMELEON_DATA`: a folder to keep this agent's data in. Never write in the add-on's own folder.
- `CHAMELEON_MEMORY`: the agent's memory folder
- `CHAMELEON_USER_WORD`: what to call the user when you tell the agent about them. Usually `user`.
- `SETTING_...`: what the user answered, see Settings

What they print to stderr goes to `~/chameleon/run/AGENT/ADDON.log`. If a command fails, the user sees the last line.

## Settings
What the user has to fill in before it runs. Each agent has their own answers.
```toml
[[settings]]
id = "key"                     # reaches the commands as SETTING_KEY
name = "bell key"
kind = "secret"
about = "It's on the back."    # optional, like everything below
steps = ["Open the bell.", "Copy the key."]
link = { name = "The bell's website", url = "https://example.com" }
optional = false

[[settings]]
id = "tone"
name = "Tone"
kind = "choice"                # the first is what it is until they pick
choices = [{ id = "ding", name = "Ding" }, { id = "dong", name = "Dong" }]
```

| `kind` | |
|---|---|
| `text` | the usual |
| `secret` | kept in the system keyring |
| `sign-in` | a button that runs `setup`; what it gets is a secret |
| `choice` | one of `choices` |
| `pick` | any number of the options `setup` finds, one on each line |
| `you` | the user's own ID there, filled in if `setup` finds it |
| `people` | who can reach them: anyone, only the user, or an allow list. The user can search by name, see below |
| `channels` | the options they hear everything in. Elsewhere, they only hear mentions. `all` is every one of them, except any with a `-` in front, such as `-123` |

These work with any of them:
```toml
more = true      # goes under More, for what most people never change
needs = "bots"   # only shown if that setting has something picked, or isn't "no"
in = "people"    # shown as part of that setting, see below
```
A `people` setting holds the IDs in the allow list, with commas between. In it goes a `choice` called `who`, with `anyone`, `you` and `list`, and any `pick`s for other lists, such as roles.

A `channels` setting has a `pick` in it called `only`, for the only channels they have (it's `none` if there are none). It can also have one called `servers`, for the only servers, and any `choice`, such as DMs. If that has `list` or `you` in it, they mean the same list and the user. An option for a channel says which server it's in with `"in": "the server's ID"`.

Your add-on has to go by all of these itself.

Agents aren't shown secrets, but one who can run commands as the user could get at the keyring.

`setup` runs while the user is filling them in, with what they have so far, and has a minute. It prints any of these, one JSON object per line, and fails with the reason on stderr:
```json
{"says": "Connected to the front door"}
{"note": "Its battery is low."}
{"link": {"name": "Add another door", "url": "https://example.com/add"}}
{"options": {"doors": [{"id": "1", "name": "Front", "group": "Home"}]}}
{"you": {"id": "42", "name": "Robin"}}
```
`you` is who the user is there, as in `from`.

For a `people` setting, `setup` also runs with what the user types as `SEARCH`. It prints who it found, as `options` for that setting, and nothing else. The rest of the time, those `options` are only for naming the IDs that are already picked.

When a `sign-in` button is pressed, `SIGN_IN` is that setting's ID and it has ten minutes. It prints an address for the user to open, waits, then prints the login:
```json
{"open": "https://example.com/login"}
{"answer": {"account": "the login"}}
```

## Connectors
Print one JSON object per line for each thing that happens, and flush it:
```json
{"on": "doorbell.rang", "id": "1042", "from": "front", "name": "Front door", "text": "Someone rang", "files": [], "reply_to": {"door": "front"}}
```
Send everything, not only what should wake them: the user's rules decide, and the agent can see the rest later. Only `on` is required. `id` stops the same thing waking them twice. `from` should never change for the same person, because the user's rules match on it.

With `reply_to`, the agent's reply comes back on stdin. Without it, only the user sees the reply. Events with the same `reply_to` are one conversation: if several are waiting, they arrive together and get one reply, and new ones join a reply that's still being written. So put the channel in it, not the message.
```json
{"text": "Coming!", "to": {"door": "front"}}
```
A `[silent]` never reaches you, on its own or after something else. With `replies_in_parts = true` in `addon.toml`, each thing the agent says comes as soon as it's whole, such as before they use a tool. Otherwise it comes all together at the end. With `shows_replying = true`, you also hear when a reply is on its way and when it isn't any more, for something like "typing...":
```json
{"replying": true, "to": {"door": "front"}}
```
A message with `"note": true` is from Chameleon, not the agent, such as when a reply failed. It never has the details, because they can be private:
```json
{"text": "Something went wrong, so this reply didn't finish.", "note": true, "to": {"door": "front"}}
```
With `takes_questions = true`, you also get what the agent has to ask the user first, if it isn't answered in the window within 5 seconds. **Show it only to the user**, and only take an answer from them: Chameleon can't check who it came from. `who` is the agent, and `note` is what anyone else there can see, or null. `all` is what a yes to all of them would cover, or null if there's no such thing. You can print an answer until you hear that the question is over. `allowed` is null if nobody answered:
```json
{"ask": 7, "who": "Moth", "what": "run a command\nrm old.txt", "why": "Deletes a file", "all": "commands in this chat", "note": "Waiting for my user to say yes or no.", "to": {"door": "front"}}
{"answer": 7, "allow": true}
{"answer": 7, "allow": true, "all": true}
{"asked": 7, "allowed": true}
```
If something goes wrong with a reply, print `{"problem": "why"}` and the user sees it. If a connector stops, it's started again after a wait, and the user sees why.

An event can say what it is, and whether turning the add-on on suggests waking for it, after how much quiet. With `needs`, it's only offered if that setting has something picked, or isn't "no":
```toml
events = [{ on = "doorbell.rang", about = "Someone rings", wakes = true, settle = "30s", needs = "doors" }]
```

Nothing wakes an agent until the user has a rule for it, in the window or in `profile.toml`:
```toml
[[wake]]
on = "doorbell.rang"      # or "doorbell.*"
from = ["front"]          # optional
message = "Go and look."  # optional
settle = "30s"            # optional; waits for this much quiet, or 10 times as long at most
at_most_every = "10m"     # optional; sooner ones wait and arrive together
quiet = { from = "23:00", to = "08:00", except = ["front"] }  # optional; wakes them after
```
A rule with `from` comes before one without, so someone can have their own.

What no rule wants is shown to the agent next time they're up, up to 50 of each kind, and kept whole in `missed/` in their folder. `missed = "drop"` in `profile.toml` drops it instead.

Something that isn't an add-on, such as a script or a cron job, can do the same:
```
chameleon wake AGENT doorbell.rang "Someone rang"
```

## `start` and `after`
`start` has 30 seconds. If it fails, the chat doesn't start and the user sees its stderr. It also runs when the add-on is turned on during a chat.

`after` has 2 minutes and gets one JSON object on stdin:
```json
{"from": "Robin", "text": "what they were told", "reply": "what they said", "time": 1797900000}
```

## Memory
A memory add-on usually has `start` print what the agent should always know, `after` save things or `tools` let the agent do it, and `replaces_memory = true` if it does the whole job.

## Checking it
```
chameleon addon try FOLDER
```

After changing one that's on, press Reload above the agent's chat, or type `/reload` in the terminal.
