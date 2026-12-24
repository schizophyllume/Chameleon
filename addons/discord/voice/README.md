# Private Discord voice (pilot)

A foreground, one-call alternative to the text connector. The operator, not the agent, starts the call. **Not yet verified in a live Discord channel.** No DM calls, Stage channels, recording, automatic rejoins or general-purpose tool access.

## Install

On macOS or Linux, use Rust, Node 22.19+ and pi (tested with 1.11.0) on PATH. From the repository root:

```sh
cargo test --locked
cargo test --locked --features chameleon/voice
cargo build --locked -p chameleon --features voice
export VOICE_TEST_BIN="$PWD/target/debug/chameleon"
cd addons/discord/voice
npm ci --ignore-scripts
npm test
```

Tests run locally; `VOICE_TEST_BIN` enables the real CLI + pi RPC test with a loopback model fixture. A later default build replaces the binary without voice. Install a separate copy if using both. No servers or speech models are bundled.

## Set up once

1. Create a dedicated **bot**, not a user token. Invite it with `bot` scope. Allow View Channel, Connect and Speak only in the intended regular voice channel. No Administrator, privileged intents or Message Content. Deny View Channel to `@everyone` and explicitly admit the bot and one human. Use Developer Mode to copy server, channel and caller IDs. The participant must consent to transcription, the chosen text endpoint and audible replies before joining. A private channel alone is not consent.
2. Set `CHAMELEON_HOME` to a new owner-only directory. In `profiles/caller/profile.toml` beneath it, use the following, replacing the user ID and choosing your actual running OpenAI-compatible chat endpoint. For loopback HTTP use an unauthenticated local server; HTTPS uses Chameleon's normal endpoint keyring. Do not put credentials in URLs. Add a short `SOUL.md` alongside the profile if desired. No add-ons, shell, folders, history, background tasks, or wildcard wake rules. Quiet hours and per-call rate limits reject input instead of queuing it.

```toml
name = "Caller"
memory = "none"
transcripts = false
keepsakes = false
[engine]
kind = "endpoint"
url = "http://127.0.0.1:8080/v1"
model = "your-chat-model"
[[wake]]
on = "discord.voice"
from = ["123456789012345678"]
```

3. Outside this checkout create a private `settings.local.json` and separate, owner-only files containing just the three credentials (mode 0600, no symlinks). Use absolute paths. `caFile` is optional for publicly trusted certificates. When used it must hold the trusted speech CA, not a server key. No unverified TLS or redirects. Replace the example values:

```json
{
  "profile":"caller", "chameleon":"/absolute/path/to/chameleon",
  "guild":"234567890123456789", "channel":"345678901234567890", "user":"123456789012345678",
  "botFile":"/private/discord.token", "sttFile":"/private/stt.token", "ttsFile":"/private/tts.token",
  "stt":"wss://speech.home.arpa/stt/v1/stream", "tts":"https://speech.home.arpa/voice/v1/speech/stream",
  "caFile":"/private/home-ca.crt", "clock":false, "threshold":360
}
```

4. Both speech services use bearer authentication on localhost or `.home.arpa`. STT receives JSON `start` (`mode: dictate`, `sampleRate: 16000`, `silence: 8`, `maxSeconds: 30`), paced 16 kHz signed mono PCM16LE binary and `end`. It must close normally after exactly one `final` with `text`, `reason: end` and `audioSeconds`. Partials never reach pi. TTS accepts `POST {"text":"…"}` and returns streaming signed mono PCM16LE (`audio/pcm` or `application/octet-stream`, `X-Mai-Audio-Format: s16le`, `X-Mai-Channels: 1`, `X-Mai-Sample-Rate: 24000`). No fallback if either provider is busy or unavailable.

## Operate

```sh
node call.mjs /private/settings.local.json --check
node call.mjs /private/settings.local.json --channels
node call.mjs /private/settings.local.json --call
```

`--check` validates the profile and starts pi without a prompt. It does not verify bot credentials, model inference, or the speech services. `--channels` logs in to list private voice channels where the bot has the permissions above. Pick one ID in the config. For `--call` have just the authorized human in the room. Verify the displayed destination and IDs. Type `join`. Wait for **Listening**. Use headphones: the receive stream ignores the bot's SSRC, but cannot remove sound leaking into another microphone. `threshold` is the RMS level for 20 ms frames; speech onset interrupts queued playback. This is not acoustic echo cancellation.

- `stop` interrupts; `mute` stops both directions locally; `unmute` resumes listening. `leave`, EOF and Ctrl-C end the session. Loss of authorization or an encrypted link ends the call; repeat the command to rejoin. Automatic limits: three minutes idle, fifteen minutes total, and 32 foreground input commands. No reconnect backlog. Interrupted answers can reset the current conversation.
- If enabled, the only tool is a local time lookup. Ask naturally; pi can request it using the complete reply `@clock`. Only the operator's matching `allow N` authorizes the fixed MCP call. `deny`, Stop, silence for 20 seconds, or a new utterance cancels the request. Only a matching successful clock response is rendered. Ordinary model speech remains unverified text, not a receipt for a tool. No general Chameleon tools or writes.
- Discord carries voice. The speech servers see audio or answer text. The selected model sees final speech text and may retain it. The connector runs as the operator, not in a sandbox. It logs status and timings, not utterances. This is an isolated foreground engine using the Chameleon profile and pi, not the daemon chat session. For privacy it cannot consult earlier chats, skills or memory.
- A busy provider, malformed media, retry or queue overflow can drop an answer. Check the endpoint health and permissions, then start a fresh turn. Changing the profile requires rejoining. Disable by leaving and using the default build; there is no persistent listener or profile migration.

## Private acceptance still required

Verify encrypted send **and** receive, both join-event orders, turn-taking, follow-up context, clock approval and denial, barge-in before and during audio, no echo loop, mute, disconnect, membership changes and clean rejoin. Compare warm and cold runs separately; capture the status timings without content. Targets, not measurements: warm p95 ≤ 2 s last voiced input to first outbound packet, p95 ≤ 150 ms detected interruption to local stop. Measure listener-side playout separately.
