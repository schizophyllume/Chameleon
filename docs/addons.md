# Making an add-on

An add-on is a folder with an `addon.toml`. It can be written in any language.

```toml
name = "Doorbell"
about = "Tells them when someone's at the door"

# All of these are optional.
events = ["doorbell.rang"]     # what it can wake an agent for
connector = "python3 watch.py" # keeps running: prints events, reads replies
tools = "python3 tools.py"     # an MCP server, over stdin and stdout
start = "python3 recall.py"    # runs before each new chat; the agent is told what it prints
after = "python3 save.py"      # runs after each reply, and reads it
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

What they print to stderr goes to `~/chameleon/run/AGENT/ADDON.log`.

## Connectors
Print one JSON object per line for each thing that happens, and flush it:
```json
{"on": "doorbell.rang", "id": "1042", "from": "front", "name": "Front door", "text": "Someone rang", "files": [], "reply_to": {"door": "front"}}
```
Send everything, not only what should wake them: the user's rules decide, and the agent can see the rest later. Only `on` is required. `id` stops the same thing waking them twice. `from` should never change for the same person, because the user's rules match on it.

With `reply_to`, the agent's reply comes back on stdin. Without it, only the user sees the reply. Events with the same `reply_to` are one conversation: if several are waiting, they arrive together and get one reply. So put the channel in it, not the message.
```json
{"text": "Coming!", "to": {"door": "front"}}
```
If a connector stops, it's started again after a wait, and the user sees why.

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
`start` has 30 seconds. If it fails, the chat doesn't start and the user sees its stderr.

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
