import { test } from 'node:test';
import assert from 'node:assert/strict';
import Opus from 'opusscript';
import { pairUpdates, activeGroup, alone, bindingOK, VoiceGate } from '../room.mjs';
import { Utterance, play, decode, phrases, Synthesis, idle, samples } from '../audio.mjs';
import { speechUrl, acceptFormat, Dictation } from '../providers.mjs';
import { Turn, approve, timeReply } from '../turn.mjs';

const ids = {
  guild: '111111111111111111',
  channel: '222222222222222222',
  user: '333333333333333333',
  bot: '444444444444444444',
};
const caller = {
  id: ids.user,
  channelId: ids.channel,
  member: { user: { id: ids.user, bot: false } },
};
const self = { id: ids.bot, channelId: ids.channel, member: { user: { id: ids.bot, bot: true } } };
const state = { guild_id: ids.guild, user_id: ids.bot, channel_id: ids.channel, session_id: 'new' };
const server = { guild_id: ids.guild, token: 'fixture', endpoint: 'voice.test' };
for (const order of ['stateFirst', 'serverFirst'])
  test('deliver matching voice updates in canonical order: ' + order, () => {
    const out = [];
    const join = pairUpdates(
      ids,
      { onVoiceStateUpdate: (s) => out.push(s), onVoiceServerUpdate: (s) => out.push(s) },
      () => out.push('leave'),
    );
    if (order === 'stateFirst') join.onVoiceStateUpdate(state);
    else join.onVoiceServerUpdate(server);
    assert.deepEqual(out, []);
    if (order === 'stateFirst') join.onVoiceServerUpdate(server);
    else join.onVoiceStateUpdate(state);
    assert.deepEqual(out, [state, server]);
    join.onVoiceServerUpdate(server);
    assert.equal(out.at(-1), 'leave');
  });
test('membership, identity and DAVE are fail closed', () => {
  assert.ok(alone(ids, [caller, self], true));
  assert.ok(alone(ids, [caller], false));
  for (const states of [
    [self],
    [self, { ...caller, member: null }],
    [caller, self, { ...caller, id: 'other' }],
    [caller, self, { ...caller, id: 'unknown', member: null }],
    [caller],
  ])
    assert.ok(!alone(ids, states, true));
  const dave = {
    protocolVersion: 1,
    session: { ready: true, getUserIds: () => [ids.bot, ids.user] },
  };
  const room = {
    voicePrivacyCode: 'ok',
    state: { status: 'ready', networking: { state: { code: 4, dave } } },
  };
  assert.ok(activeGroup(room, ids));
  dave.protocolVersion = 0;
  assert.ok(!activeGroup(room, ids));
  dave.protocolVersion = 1;
  dave.session.ready = false;
  assert.ok(!activeGroup(room, ids));
  dave.session.ready = true;
  dave.session.getUserIds = () => [ids.user, ids.bot, 'other'];
  assert.ok(!activeGroup(room, ids));
  const mapping = { userId: ids.user, audioSSRC: 22 };
  assert.ok(bindingOK(ids, mapping, 22));
  assert.ok(!bindingOK(ids, undefined, 22));
  assert.ok(!bindingOK(ids, mapping, 23));
  assert.ok(!bindingOK(ids, { ...mapping, userId: ids.bot }, 22));
});
test('mute, stop and loss of occupancy synchronously revoke old generation', () => {
  const g = new VoiceGate();
  const a = g.begin();
  g.stop();
  assert.ok(a.aborted);
  const b = g.begin();
  g.mute(true);
  assert.ok(b.aborted);
  assert.throws(() => g.begin());
  g.mute(false);
  const c = g.begin();
  g.close();
  assert.ok(c.aborted);
  assert.throws(() => g.begin());
});
test('real Opus: decode to 16k mono and play 24k mono as paced 48k stereo', async () => {
  const codec = new Opus(48000, 2, Opus.Application.VOIP);
  const sent = [];
  const pcm = Buffer.alloc(1920);
  pcm.fill(17);
  const signal = new AbortController().signal;
  const tx = play(
    { send: (b) => sent.push(Buffer.from(b)), quiet: () => {}, guard: () => true },
    signal,
  );
  await tx.write(pcm.subarray(0, 37));
  await tx.write(pcm.subarray(37));
  await tx.finish();
  assert.equal(sent.length, 7);
  assert.equal(codec.decode(sent[0]).length, 3840);
  const dec = new Opus(16000, 1, Opus.Application.VOIP);
  assert.equal(decode(dec, sent[0]).length, 640);
  assert.ok(samples(decode(dec, sent[1])) > 0);
  assert.ok(sent.slice(2).every((p) => p.equals(Buffer.from([248, 255, 254]))));
  codec.delete();
  dec.delete();
});
test('no more Opus packets after interruption', async () => {
  const stop = new AbortController();
  let packets = 0;
  const tx = play(
    {
      send: () => {
        packets++;
        stop.abort();
      },
      guard: () => true,
      quiet: () => {},
    },
    stop.signal,
  );
  await assert.rejects(tx.write(Buffer.alloc(3840)));
  tx.dispose();
  assert.equal(packets, 1);
});
test('VAD gates noise, includes pre-roll, emits one close and no infinite speech', () => {
  const events = [];
  const vad = new Utterance({
    start: () => events.push('open'),
    send: (b) => events.push(b.length),
    end: () => events.push('end'),
  });
  const quiet = Buffer.alloc(640),
    talk = Buffer.alloc(640, 27);
  for (let i = 0; i < 24; i++) vad.push(quiet);
  vad.push(talk);
  vad.push(quiet);
  assert.deepEqual(events, []);
  for (let i = 0; i < 24; i++) vad.push(talk);
  for (let i = 0; i < 60; i++) vad.push(quiet);
  assert.equal(events[0], 'open');
  assert.equal(events.at(-1), 'end');
  assert.equal(events.filter((x) => x === 'end').length, 1);
  assert.ok(events.includes(1280));
  assert.ok(events.filter((x) => x === 1280).length > 12);
  assert.ok(idle(0, 181000));
  assert.ok(!idle(50, 80));
});
test('speech format and URLs: no plain HTTP, user info, wrong origin, bad channels or WAV', () => {
  for (const u of [
    'http://localhost/stt',
    'wss://person@host/',
    'wss://host/path#data',
    'wss://example.com/',
  ])
    assert.throws(() => speechUrl(u, 'wss:'));
  assert.equal(speechUrl('wss://stt.home.arpa/stt/v1/stream', 'wss:').pathname, '/stt/v1/stream');
  const ok = {
    'x-mai-audio-format': 's16le',
    'x-mai-channels': '1',
    'x-mai-sample-rate': '24000',
    'content-type': 'application/octet-stream',
  };
  assert.doesNotThrow(() => acceptFormat(ok));
  for (const k of Object.keys(ok)) assert.throws(() => acceptFormat({ ...ok, [k]: 'bad' }));
});
test('only final after explicit end, at most one, no text in thrown errors', () => {
  const d = new Dictation();
  d.receive({ type: 'partial', text: 'private' });
  assert.throws(() => d.receive({ type: 'final', text: 'private', reason: 'end' }));
  const ok = new Dictation();
  ok.end();
  ok.receive({ type: 'final', text: ' yes ', reason: 'end', audioSeconds: 1 });
  assert.equal(ok.result(32000), 'yes');
  assert.throws(() => ok.receive({ type: 'final', text: 'again' }));
  const empty = new Dictation();
  empty.end();
  assert.throws(() => empty.result(32000));
});
test('early sentence, no repeated prefix, no markup or silent marker', () => {
  const p = phrases();
  assert.deepEqual(p('A short answer. More'), ['A short answer.']);
  assert.deepEqual(p(' here!', true), ['More here!']);
  assert.deepEqual(phrases()('[silent]', true), []);
  assert.deepEqual(phrases()('```dangerous```', true), []);
});
test('abort cancels pending TTS, serial bounded wait and stale phrases', async () => {
  const c = new AbortController();
  let count = 0;
  const q = new Synthesis(async (text, signal) => {
    count++;
    await new Promise((resolve) => signal.addEventListener('abort', resolve, { once: true }));
  }, c.signal);
  q.add('first');
  q.add('second');
  assert.throws(() => q.add('x'.repeat(4097)));
  c.abort();
  await q.drain().catch(() => {});
  assert.equal(count, 1);
});
test('clock requires matching typed approval, schema and receipt; deny free text', () => {
  assert.ok(approve('allow 8', 8));
  assert.ok(!approve('allow 7', 8));
  assert.ok(!approve('yes', 8));
  const receipt = {
    jsonrpc: '2.0',
    id: 8,
    result: { isError: false, content: [{ type: 'text', text: '13:05' }] },
  };
  assert.match(timeReply(receipt, 8), /13:05/);
  assert.throws(() => timeReply(receipt, 9));
  receipt.result.isError = true;
  assert.throws(() => timeReply(receipt, 8));
  receipt.result.isError = false;
  receipt.result.content[0].text = 'private';
  assert.throws(() => timeReply(receipt, 8));
});
test('delayed or duplicate final, retry and canceled work cannot speak', () => {
  const c = new AbortController(),
    sent = [];
  const turn = new Turn(3, c.signal, (t) => sent.push(t));
  turn.receive({ turn: 2, kind: 'text', text: 'stale.' });
  turn.receive({ turn: 3, kind: 'text', text: 'Speak now. Then' });
  assert.deepEqual(sent, ['Speak now.']);
  c.abort();
  turn.receive({ turn: 3, kind: 'done' });
  assert.deepEqual(sent, ['Speak now.']);
});
