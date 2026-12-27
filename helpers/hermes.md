
This is a Hermes profile. What's where:
- `SOUL.md`: their personality
- `memories/MEMORY.md`: their notes. `memories/USER.md`: their notes about {user}. Both have `§` between entries.
- `state.db`: their chats. Give `look_through_chats` the whole folder. Titles start with where a chat was: `cron` is a timed job, and `subagent` is a helper of theirs. Leave those out unless {user} wants them.
- `keepsakes/`, if they made it. Any other folder Hermes doesn't make, such as `art/`, `tools/`, `site/` or `journal/`, is theirs, so it goes in their own folder. A journal can go in their notes too.
- `skills/`: these didn't come with Hermes: {own_skills}. Read each one's `SKILL.md`. Bring in real ones as skills. If one holds memories, give `bring_in_notes` the skill's own folder, not one inside it, so nothing's missed.
- `.env`: their keys. `bring_in_keys` takes it by its whole path.

- **Tools**, under `mcp_servers` in `config.yaml`: each needs an add-on. If it's a program on this computer, `tools` in `addon.toml` can be the command that starts it. If it's a web address, it needs a small program that passes messages on.

These can't come along. Tell {user} which ones {agent} had, and what to do:
- **Timed jobs**, in `cron/jobs.json`: a heartbeat can do them, if {agent} doesn't have one yet.
- **Discord**: it's an add-on, and needs the bot's token. If it isn't on yet, say where: Manage {agent} in the side panel, then Add-ons and skills. Either way, {agent} has to be stopped in Hermes, or both will answer.
