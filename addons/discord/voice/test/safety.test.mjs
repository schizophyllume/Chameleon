import { test } from 'node:test';
import assert from 'node:assert/strict';
import { writeFile, mkdtemp, rm, chmod, symlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { configFrom, ownerFile } from '../config.mjs';
import { Loop } from '../loop.mjs';
import { setTimeout as sleep } from 'node:timers/promises';

const uid = '111111111111111111';
test('private file loader rejects public files and links, validates distinct tokens', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'settings-'));
  t.after(() => rm(dir, { force: true, recursive: true }));
  const config = join(dir, 'settings.local.json'),
    token = join(dir, 'token'),
    alias = join(dir, 'alias');
  await writeFile(token, 'fixture-only-not-secret'.repeat(2), { mode: 0o600 });
  await symlink(token, alias);
  assert.throws(() => ownerFile(alias));
  await chmod(token, 0o644);
  assert.throws(() => ownerFile(token));
  await chmod(token, 0o600);
  await writeFile(
    config,
    JSON.stringify({
      guild: uid,
      user: uid,
      channel: uid,
      profile: 'test',
      chameleon: '/bin/false',
      botFile: token,
      sttFile: token,
      ttsFile: token,
      stt: 'wss://localhost/',
      tts: 'https://localhost/',
    }),
    { mode: 0o600 },
  );
  assert.throws(() => configFrom(config));
});
test('non-interactive call refuses before reading credentials', () => {
  const run = spawnSync(
    process.execPath,
    [fileURLToPath(new URL('../call.mjs', import.meta.url)), '/unknown', '--call'],
    { encoding: 'utf8' },
  );
  assert.equal(run.status, 2);
  assert.match(run.stderr, /interactive/);
});
test('stop after model completion invalidates partial delivery in the engine', async () => {
  let cut;
  const sent = [];
  const agent = {
    async final(turn, text, signal, got) {
      got({ turn, kind: 'text', text: 'Answer. ' });
      got({ turn, kind: 'done' });
    },
    cut: (id) => (cut = id),
  };
  const loop = new Loop({
    agent,
    config: {},
    output: { guard: () => true, send: () => sent.push(1), quiet: () => {} },
    status: () => {},
    speak: async (c, t, s, write) => {
      await write(Buffer.alloc(32000));
    },
  });
  const sig = loop.gate.begin();
  const pending = loop.respond(1, 'hello', sig).catch(() => {});
  await sleep(12);
  loop.stop();
  await pending;
  assert.equal(cut, 1);
  assert.ok(sent.length < 5);
  loop.close();
});
test('voice cannot authorize a tool and Stop revokes the local prompt', async () => {
  const agent = {
    async final(turn, text, signal, got) {
      got({ turn, kind: 'clock' });
    },
  };
  const loop = new Loop({
    agent,
    config: { clock: true },
    output: { guard: () => true, quiet: () => {} },
    status: () => {},
  });
  const pending = loop.respond(4, 'allow 4', loop.gate.begin());
  await sleep(10);
  assert.equal(typeof loop.answer, 'function');
  loop.stop();
  await pending;
  assert.equal(loop.answer, null);
  loop.close();
});
