import { test } from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { connectAgent, readClock, limitedEnv } from '../agent.mjs';
import { Loop } from '../loop.mjs';

const profile = 'caller',
  speaker = '123456789012345678';
const required = {
  skip:
    !process.env.VOICE_TEST_BIN &&
    'set VOICE_TEST_BIN and provide pi to run the Rust/SDK integration',
};

test('no bot or provider credentials in the engine environment', () => {
  const env = limitedEnv({
    PATH: '/bin',
    HOME: '/home/example',
    SETTING_TOKEN: 'bad',
    DISCORD_TOKEN: 'bad',
    CHAMELEON_HOME: 'here',
    NODE_OPTIONS: 'bad',
    STT_TOKEN: 'bad',
  });
  assert.deepEqual(env, { PATH: '/bin', HOME: '/home/example', CHAMELEON_HOME: 'here' });
});

test(
  'real Chameleon and pi RPC against an isolated local model fixture',
  { ...required, timeout: 45000 },
  async (t) => {
    const home = await mkdtemp(join(tmpdir(), 'voice-'));
    const folder = join(home, 'profiles', profile);
    await mkdir(folder, { recursive: true });
    const requests = [];
    const server = createServer(async (req, res) => {
      let buf = '';
      for await (const part of req) buf += part;
      const data = JSON.parse(buf);
      requests.push(data);
      const answer =
        requests.length === 1
          ? 'Hello there. '
          : requests.length === 2
            ? '@clock'
            : 'Should not finish. ';
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = (delta, reason = null) =>
        res.write(
          `data: ${JSON.stringify({ id: 'fixture', model: 'fixture', object: 'chat.completion.chunk', created: 1, choices: [{ index: 0, delta, finish_reason: reason }] })}\n\n`,
        );
      send({ role: 'assistant', content: answer });
      await sleep(requests.length === 3 ? 500 : 100);
      if (answer.startsWith('Hello')) send({ content: 'Anything else?' });
      send({}, 'stop');
      res.end('data: [DONE]\n\n');
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const chameleon = resolve(process.env.VOICE_TEST_BIN),
      endpoint = `http://127.0.0.1:${server.address().port}/v1`;
    const env = { ...limitedEnv(process.env), CHAMELEON_HOME: home, HOME: home };
    const cfg = { chameleon, profile, user: speaker };
    t.after(async () => {
      server.closeAllConnections();
      server.close();
      await rm(home, { recursive: true, force: true });
    });
    await writeFile(
      join(folder, 'profile.toml'),
      `name="Caller"\nmemory="none"\ntranscripts=false\nkeepsakes=false\n[engine]\nkind="endpoint"\nurl="${endpoint}"\nmodel="fixture"\n[[wake]]\non="discord.voice"\nfrom=["${speaker}"]\n`,
    );
    await writeFile(join(folder, 'SOUL.md'), 'Speak briefly.');
    await assert.rejects(connectAgent({ ...cfg, user: '888888888888888888' }, () => {}, env));
    let lost = false;
    const agent = await connectAgent(
      cfg,
      () => {
        lost = true;
      },
      env,
    );
    t.after(() => agent.close());
    assert.equal(agent.endpoint, endpoint);
    const events = [];
    const c = new AbortController();
    await agent.final(1, 'How are you?', c.signal, (e) => events.push(e));
    assert.equal(events.map((e) => e.text ?? '').join(''), 'Hello there. Anything else?');
    assert.equal(events.at(-1).kind, 'done');
    assert.ok(events.filter((e) => e.kind === 'text').length >= 2);
    const clock = [];
    await agent.final(2, 'What time is it?', c.signal, (e) => clock.push(e));
    assert.deepEqual(clock, [{ turn: 2, kind: 'clock' }]);
    assert.match(await readClock(chameleon, 2, c.signal, env), /^The local time is \d\d:\d\d\.$/);
    assert.equal(requests.length, 2);
    assert.ok(requests[1].messages.some((m) => JSON.stringify(m).includes('How are you?')));
    assert.ok(requests.every((r) => !r.tools?.length));
    const abort = new AbortController();
    const stop = agent.final(3, 'interrupt', abort.signal, () => abort.abort());
    await assert.rejects(stop);
    await sleep(150);
    assert.equal(lost, false);
    assert.deepEqual((await readdir(folder)).sort(), ['SOUL.md', 'profile.toml']);
    assert.ok(!(await readdir(home)).includes('run'));
  },
);

test('full loop: one final, early playback, local stop, no late replay', async () => {
  const packets = [];
  let route,
    finals = 0,
    complete = false;
  const events = [];
  const agent = {
    async final(id, text, sig, got) {
      finals++;
      got({ turn: id, kind: 'text', text: 'Got it. ' });
      await sleep(90);
      complete = true;
      got({ turn: id, kind: 'done' });
    },
  };
  const loop = new Loop({
    agent,
    config: {},
    status: (s) => events.push(s),
    output: { guard: () => true, send: (b) => packets.push(b), quiet: () => {} },
    listen: (_cfg, sig, cb) => {
      route = cb;
      return {
        send() {},
        end() {
          cb('question');
        },
      };
    },
    speak: async (_cfg, text, sig, write) => {
      await write(Buffer.alloc(2880, 12));
    },
  });
  for (let n = 0; n < 12; n++) loop.frame(Buffer.alloc(640, 25));
  for (let n = 0; n < 18; n++) loop.frame(Buffer.alloc(640));
  await sleep(14);
  assert.ok(packets.length);
  assert.equal(complete, false);
  const before = packets.length;
  for (let n = 0; n < 4; n++) loop.frame(Buffer.alloc(640, 25));
  loop.stop();
  route('late');
  await sleep(120);
  assert.equal(finals, 1);
  assert.equal(packets.length, before);
  loop.close();
});
