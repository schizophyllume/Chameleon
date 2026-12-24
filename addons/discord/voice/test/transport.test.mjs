import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { Readable } from 'node:stream';
import { Media, safeRoom } from '../transport.mjs';
import { SSRCMap } from '@discordjs/voice';
import Opus from 'opusscript';
import { setTimeout as sleep } from 'node:timers/promises';

const ids = {
  guild: '111111111111111111',
  channel: '222222222222222222',
  user: '333333333333333333',
  bot: '444444444444444444',
};
function fixture() {
  const map = new SSRCMap();
  const session = {
    ready: true,
    getUserIds: () => [ids.user, ids.bot],
    canPassthrough: () => false,
  };
  const receiver = new Readable({ objectMode: true, read() {} });
  const room = Object.assign(new EventEmitter(), {
    voicePrivacyCode: 'yes',
    state: {
      status: 'ready',
      networking: { state: { code: 4, dave: { protocolVersion: 1, session } } },
    },
    receiver: {
      ssrcMap: map,
      subscribe: (id) => {
        assert.equal(id, ids.user);
        return receiver;
      },
    },
  });
  const frames = [];
  let ended = 0,
    valid = true;
  const media = new Media(
    room,
    ids,
    () => valid,
    () => {
      ended++;
      media.close();
    },
  );
  const loop = { frame: (f) => frames.push(f), gate: { muted: false }, close() {} };
  return {
    map,
    receiver,
    room,
    session,
    frames,
    media,
    loop,
    start: () => media.open(loop),
    invalid: () => {
      valid = false;
    },
    ended: () => ended,
  };
}
test('no subscription until DAVE and occupancy agree', () => {
  const f = fixture();
  assert.ok(safeRoom(f.room, ids, () => true));
  f.session.canPassthrough = () => true;
  assert.equal(
    safeRoom(f.room, ids, () => true),
    false,
  );
  f.session.canPassthrough = () => false;
  f.invalid();
  assert.throws(f.start);
  f.media.close();
});
test('only authorized SSRC gets decoded; close on remap and drop buffered packets', async () => {
  const f = fixture();
  f.start();
  const encoder = new Opus(48000, 2, Opus.Application.VOIP);
  const packet = Buffer.from(encoder.encode(Buffer.alloc(3840, 35), 960));
  encoder.delete();
  f.map.update({ userId: ids.user, audioSSRC: 11 });
  f.receiver.push(packet);
  await sleep(10);
  assert.equal(f.frames.length, 1);
  f.map.update({ userId: '555555555555555555', audioSSRC: 11 });
  assert.equal(f.ended(), 1);
  await sleep(35);
  assert.equal(f.frames.length, 1);
});
test('loss of channel authorization stops before a packet reaches the decoder', async () => {
  const f = fixture();
  f.start();
  f.invalid();
  f.receiver.push(Buffer.from([248, 255, 254]));
  await sleep(15);
  assert.equal(f.frames.length, 0);
  assert.equal(f.ended(), 1);
});
test('unmapped frames never reach VAD', async () => {
  const f = fixture();
  f.start();
  f.receiver.push(Buffer.from([248, 255, 254]));
  await sleep(10);
  assert.equal(f.frames.length, 0);
  f.media.close();
});
