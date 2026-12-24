import Opus from 'opusscript';
import { setTimeout as sleep } from 'node:timers/promises';

export const idle = (last, now) => now - last >= 180_000;
export function samples(b) {
  let sum = 0;
  for (let i = 0; i < b.length; i += 2) sum += b.readInt16LE(i) ** 2;
  return Math.sqrt(sum / (b.length / 2));
}

// libopus handles the input rate conversion. A 20 ms frame is 320 mono samples.
export function decode(codec, packet) {
  if (!packet?.length || packet.length > 4096) throw new Error('Invalid Opus packet');
  const frame = codec.decode(packet);
  if (!frame.length || frame.length > 3840 || frame.length % 2)
    throw new Error('Invalid Opus duration');
  return Buffer.from(frame);
}

export class Utterance {
  constructor(sink, threshold = 360) {
    this.sink = sink;
    this.threshold = threshold;
    this.reset();
  }
  reset() {
    this.pre = [];
    this.hot = 0;
    this.quiet = 0;
    this.frames = 0;
    this.half = null;
  }
  push(frame) {
    if (frame.length !== 640) throw new Error('Expected 20 ms PCM');
    const loud = samples(frame) >= this.threshold;
    if (!this.frames) {
      this.pre.push(frame);
      if (this.pre.length > 8) this.pre.shift();
      this.hot = loud ? this.hot + 1 : 0;
      if (this.hot < 3) return;
      this.sink.start();
      for (const piece of this.pre) this.send(piece);
      this.pre = [];
    } else this.send(frame);
    this.quiet = loud ? 0 : this.quiet + 1;
    if (this.quiet >= 16 || this.frames >= 1250) {
      if (this.half) this.sink.send(this.half);
      this.reset();
      this.sink.end();
    }
  }
  send(piece) {
    this.frames++;
    if (this.half) {
      this.sink.send(Buffer.concat([this.half, piece]));
      this.half = null;
    } else this.half = piece;
  }
}

// Do not enqueue a Discord track per phrase. One packet in flight, paced locally;
// the next cancellation check runs after the wait and immediately before dispatch.
export function play(output, signal) {
  const codec = new Opus(48000, 2, Opus.Application.VOIP);
  let due = 0,
    closed = false,
    tail = Buffer.alloc(0),
    sent = false;
  function dispose() {
    if (closed) return;
    closed = true;
    tail = Buffer.alloc(0);
    codec.delete();
    signal.removeEventListener('abort', dispose);
    if (sent) output.quiet();
  }
  signal.addEventListener('abort', dispose, { once: true });
  async function packet(data) {
    const wait = due - performance.now();
    if (wait > 0) await sleep(wait, null, { signal });
    signal.throwIfAborted();
    if (closed || !output.guard()) throw new Error('No active recipient');
    if (output.send(data) === false) throw new Error('No voice link');
    sent = true;
    due = Math.max(performance.now(), due) + 20;
  }
  async function write(b) {
    signal.throwIfAborted();
    const pcm = Buffer.concat([tail, b]);
    let i = 0;
    for (; i + 960 <= pcm.length; i += 960) {
      signal.throwIfAborted();
      const stereo = Buffer.allocUnsafe(3840);
      for (let j = 0; j < 480; j++) {
        const v = pcm.readInt16LE(i + 2 * j);
        for (let k = 0; k < 8; k += 2) stereo.writeInt16LE(v, j * 8 + k);
      }
      await packet(Buffer.from(codec.encode(stereo, 960)));
    }
    tail = Buffer.from(pcm.subarray(i));
  }
  async function finish() {
    try {
      if (tail.length % 2) throw new Error('Partial sample');
      if (tail.length) await write(Buffer.alloc(960 - tail.length));
      if (sent) for (let n = 0; n < 5; n++) await packet(Buffer.from([0xf8, 0xff, 0xfe]));
    } finally {
      dispose();
    }
  }
  return { write, finish, dispose };
}

export function phrases() {
  let pending = '',
    suppressed = false;
  return (delta, final = false) => {
    if (suppressed) return [];
    pending += delta;
    if (pending.length > 4096) throw new Error('Reply too long');
    const result = [];
    while (pending) {
      const found = /[.!?](?=\s|$)|\n/.exec(pending);
      let at = found ? found.index + 1 : final ? pending.length : 0;
      if (at > 240 || (!at && pending.length > 240)) {
        at = pending.lastIndexOf(' ', 240);
        if (at < 1) throw new Error('Unbroken input');
      }
      if (!at) break;
      const raw = pending.slice(0, at).trim();
      pending = pending.slice(at);
      if (/\[silent\]|[`<>]|https?:|^@|\[|\]/i.test(raw)) {
        suppressed = true;
        break;
      }
      const words = raw.replace(/[*_#~]/g, '').trim();
      if (words) result.push(words);
    }
    return result;
  };
}

// One synthesis in progress. Bounded text, never prefetched audio from another turn.
export class Synthesis {
  queue = [];
  work = null;
  chars = 0;
  constructor(speak, signal, onError = () => {}) {
    this.speak = speak;
    this.signal = signal;
    this.onError = onError;
    signal.addEventListener(
      'abort',
      () => {
        this.queue = [];
      },
      { once: true },
    );
  }
  add(text) {
    this.signal.throwIfAborted();
    if ((this.chars += text.length) > 1200 || this.queue.length >= 10)
      throw new Error('Response backlog');
    this.queue.push(text);
    if (!this.work) this.work = this.pump();
  }
  async pump() {
    try {
      while (this.queue.length && !this.signal.aborted)
        await this.speak(this.queue.shift(), this.signal);
    } catch {
      this.queue = [];
      if (!this.signal.aborted) this.onError();
    } finally {
      this.work = null;
    }
  }
  async drain() {
    await this.work;
    this.signal.throwIfAborted();
  }
}
