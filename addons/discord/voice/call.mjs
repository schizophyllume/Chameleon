import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import { once } from 'node:events';
import {
  Client,
  GatewayIntentBits as Intent,
  Events,
  ChannelType,
  PermissionFlagsBits as Perm,
} from 'discord.js';
import { joinVoiceChannel, entersState, VoiceConnectionStatus as Voice } from '@discordjs/voice';
import { configFrom } from './config.mjs';
import { alone, pairUpdates } from './room.mjs';
import { Media, safeRoom } from './transport.mjs';
import { Loop } from './loop.mjs';
import { connectAgent } from './agent.mjs';

const [path, mode, ...rest] = process.argv.slice(2);
const status = (s) => console.error(s);
let client,
  agent,
  room,
  media,
  loop,
  cli,
  deadline,
  ended = false,
  joining = false;
function leave(problem = false) {
  if (ended) return;
  ended = true;
  clearTimeout(deadline);
  try {
    media?.close();
    loop?.close();
  } finally {
    agent?.close();
    cli?.close();
    process.stdin.pause();
    try {
      if (room && room.state.status !== Voice.Destroyed) room.destroy();
    } finally {
      client?.destroy().catch(() => {});
    }
  }
  if (problem) {
    process.exitCode = 1;
    status(
      'Voice stopped. Check the profile, permissions, channel membership and encrypted connection.',
    );
  } else status('Voice closed.');
}
const fail = () => leave(true);
function permitted(channel) {
  const guild = channel?.guild,
    bot = guild?.members.me;
  return (
    channel?.type === ChannelType.GuildVoice &&
    guild.available &&
    bot &&
    channel.permissionsFor(guild.roles.everyone)?.has(Perm.ViewChannel) === false &&
    !bot.permissions.has(Perm.Administrator) &&
    channel.permissionsFor(bot)?.has([Perm.ViewChannel, Perm.Connect, Perm.Speak])
  );
}
async function main() {
  if (!path || !['--check', '--channels', '--call'].includes(mode) || rest.length) {
    status('Usage: node call.mjs /absolute/settings.local.json --check | --channels | --call');
    process.exitCode = 2;
    return;
  }
  if (mode === '--call' && !process.stdin.isTTY) {
    status('Use an interactive terminal.');
    process.exitCode = 2;
    return;
  }
  const config = configFrom(path, mode === '--channels');
  deadline = setTimeout(fail, 45000);
  if (mode !== '--channels') {
    agent = await connectAgent(config, fail);
    if (ended) {
      agent.close();
      return;
    }
    status(
      `Final text goes to ${new URL(agent.endpoint).origin}. Voice tools: ${config.clock ? 'clock with typed approval' : 'off'}.`,
    );
    if (mode === '--check') {
      status('Profile and engine ready. No Discord login or speech request.');
      leave();
      return;
    }
  }
  client = new Client({ intents: [Intent.Guilds, Intent.GuildVoiceStates] });
  for (const event of [
    Events.Error,
    Events.ShardDisconnect,
    Events.ShardReconnecting,
    Events.Invalidated,
    Events.ShardError,
  ])
    client.on(event, fail);
  const ready = once(client, Events.ClientReady, { signal: AbortSignal.timeout(25000) });
  await Promise.all([ready, client.login(config.botKey)]);
  if (ended) return;
  const guild = client.guilds.cache.get(config.guild);
  if (!guild?.available) throw new Error('Guild unavailable');
  if (mode === '--channels') {
    for (const channel of guild.channels.cache.values())
      if (permitted(channel)) status(`${channel.id} ${JSON.stringify(channel.name)}`);
    leave();
    return;
  }
  const ids = { bot: client.user.id, user: config.user, channel: config.channel, guild: guild.id };
  const present = (joined) =>
    !ended &&
    client.isReady() &&
    permitted(guild.channels.cache.get(ids.channel)) &&
    alone(ids, guild.voiceStates.cache.values(), joined);
  const occupied = () => !!present(true);
  if (!present(false) || guild.members.me.voice.channelId)
    throw new Error('Expected only the authorized user');
  const member = await guild.members.fetch(ids.user);
  if (member.user.bot || !present(false) || ended) throw new Error('No approved caller');
  client.on(Events.VoiceStateUpdate, (was, now) => {
    if (ended || now.guild.id !== ids.guild) return;
    if (was.channelId !== ids.channel && now.channelId !== ids.channel) return;
    if (now.id === ids.bot && !joining) return fail();
    if (now.id !== ids.bot && now.id !== ids.user) return fail();
    if (now.channelId !== ids.channel || (loop && !occupied())) fail();
  });
  for (const event of [Events.GuildUnavailable, Events.GuildDelete])
    client.on(event, (g) => {
      if (g.id === ids.guild) fail();
    });
  client.on(Events.ChannelDelete, (c) => {
    if (c.id === ids.channel) fail();
  });
  async function join() {
    if (joining || !present(false) || guild.members.me.voice.channelId) return fail();
    joining = true;
    clearTimeout(deadline);
    deadline = setTimeout(fail, 30000);
    status('Joining. Waiting for both voice updates and an encrypted two-member session.');
    room = joinVoiceChannel({
      channelId: ids.channel,
      guildId: ids.guild,
      adapterCreator: (methods) => guild.voiceAdapterCreator(pairUpdates(ids, methods, fail)),
      selfDeaf: false,
      selfMute: false,
      daveEncryption: true,
      decryptionFailureTolerance: 0,
    });
    room.on('error', fail);
    room.on('stateChange', (before, after) => {
      if (
        !ended &&
        (after.status === Voice.Disconnected ||
          after.status === Voice.Destroyed ||
          (before.status === Voice.Ready && after.status !== Voice.Ready))
      )
        fail();
    });
    await entersState(room, Voice.Ready, 18000);
    for (let n = 0; n < 100 && !ended && !safeRoom(room, ids, occupied); n++) await wait(75);
    if (ended || !safeRoom(room, ids, occupied)) return fail();
    await room.getVerificationCode(ids.user);
    if (ended || !safeRoom(room, ids, occupied)) return fail();
    media = new Media(room, ids, occupied, fail);
    loop = new Loop({ agent, config, output: media.output(), status });
    media.open(loop);
    clearTimeout(deadline);
    deadline = setTimeout(() => leave(), 15 * 60_000);
    status('Listening. mute / unmute / stop / leave. Use headphones.');
  }
  clearTimeout(deadline);
  deadline = setTimeout(() => leave(), 90000);
  status(
    `Bot ${ids.bot}, private channel ${ids.channel}, caller ${ids.user}. Confirm the caller consents to live transcription and replies. Type join or leave.`,
  );
  cli = createInterface({ input: process.stdin, terminal: false });
  cli.on('close', () => leave());
  cli.on('line', (line) => {
    if (ended) return;
    if (line === 'leave') return leave();
    if (!joining && line === 'join') return void join().catch(fail);
    if (!loop) return;
    if (['stop', 'mute', 'unmute'].includes(line)) {
      media.reset();
      if (line === 'stop') {
        loop.stop();
        status(loop.gate.muted ? 'Muted' : 'Stopped; listening.');
      } else loop.mute(line === 'mute');
    } else if (loop.answer) loop.answer(line);
  });
}
for (const event of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.once(event, () => leave());
process.on('unhandledRejection', fail);
process.once('uncaughtException', fail);
main().catch(fail);
