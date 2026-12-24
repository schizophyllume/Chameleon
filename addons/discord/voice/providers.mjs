import { request } from 'node:https';
import WebSocket from 'ws';

// Only owner configuration selects services. Never take an endpoint from a turn.
export function speechUrl(raw, protocol) {
  const url = new URL(raw);
  if (
    url.protocol !== protocol ||
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    !/^(?:localhost|127\.0\.0\.1|[a-z0-9.-]+\.home\.arpa)$/.test(url.hostname)
  )
    throw new Error('Expected a verified home or loopback speech service');
  return url;
}
export function acceptFormat(h) {
  if (
    h['x-mai-audio-format'] !== 's16le' ||
    h['x-mai-sample-rate'] !== '24000' ||
    h['x-mai-channels'] !== '1' ||
    !['audio/pcm', 'application/octet-stream'].includes(h['content-type']?.split(';')[0])
  )
    throw new Error('Unsupported speech stream');
}
export class Dictation {
  end() {
    this.ended = true;
  }
  receive(msg) {
    if (this.final || !msg || typeof msg.text !== 'string' || msg.text.length > 4096)
      throw new Error('Invalid transcription');
    if (msg.type === 'partial') return;
    if (msg.type !== 'final' || !this.ended || msg.reason !== 'end')
      throw new Error('Unexpected final');
    this.final = msg;
  }
  result(bytes) {
    if (
      !this.final ||
      !Number.isFinite(this.final.audioSeconds) ||
      Math.abs(this.final.audioSeconds - bytes / 32000) > 0.011
    )
      throw new Error('Incomplete transcription');
    return this.final.text.trim();
  }
}

// Only one socket per utterance. Drain pre-roll below the provider's 40 messages/s limit.
export function transcribe(config, signal, onText, onFail) {
  signal.throwIfAborted();
  const ws = new WebSocket(speechUrl(config.stt, 'wss:'), {
    ca: config.ca,
    followRedirects: false,
    handshakeTimeout: 3000,
    perMessageDeflate: false,
    maxPayload: 16384,
    headers: { Authorization: `Bearer ${config.sttKey}` },
  });
  const state = new Dictation(),
    queue = [];
  let sent = 0,
    ending = false,
    settled = false,
    timer,
    pending = false;
  let deadline = setTimeout(fail, 32000);
  function dispose() {
    clearTimeout(timer);
    clearTimeout(deadline);
    queue.length = 0;
    settled = true;
    signal.removeEventListener('abort', dispose);
    if (ws.readyState !== WebSocket.CLOSED) ws.terminate();
  }
  function fail() {
    if (!settled) {
      dispose();
      if (!signal.aborted) onFail();
    }
  }
  function pump() {
    if (settled || pending || ws.readyState !== WebSocket.OPEN) return;
    if (ws.bufferedAmount > 16000) return fail();
    if (queue.length) {
      const b = queue.shift();
      sent += b.length;
      ws.send(b);
      pending = true;
      timer = setTimeout(
        () => {
          pending = false;
          pump();
        },
        queue.length > 1 ? 32 : 36,
      );
    } else if (ending && !state.ended) {
      state.end();
      ws.send(JSON.stringify({ type: 'end' }));
      clearTimeout(deadline);
      deadline = setTimeout(fail, 5000);
    }
  }
  ws.on('error', fail);
  ws.on('open', () => {
    if (settled) return;
    ws.send(
      JSON.stringify({
        type: 'start',
        mode: 'dictate',
        sampleRate: 16000,
        silence: 8,
        maxSeconds: 30,
      }),
    );
    pump();
  });
  ws.on('message', (data, binary) => {
    try {
      if (binary) return fail();
      state.receive(JSON.parse(data));
    } catch {
      fail();
    }
  });
  ws.on('close', (code) => {
    if (settled) return;
    let text;
    try {
      if (code !== 1000) return fail();
      text = state.result(sent);
    } catch {
      return fail();
    }
    dispose();
    if (!signal.aborted && text) onText(text);
  });
  signal.addEventListener('abort', dispose, { once: true });
  return {
    send(b) {
      if (settled) return;
      if (ending || !Buffer.isBuffer(b) || ![640, 1280].includes(b.length) || queue.length >= 18)
        return fail();
      queue.push(b);
      pump();
    },
    end() {
      ending = true;
      pump();
    },
  };
}

export async function synthesize(config, text, signal, write) {
  if (!text.trim() || text.length > 240) throw new Error('Invalid phrase');
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(25000)]);
  deadline.throwIfAborted();
  const res = await new Promise((resolve, reject) => {
    const req = request(
      speechUrl(config.tts, 'https:'),
      {
        method: 'POST',
        ca: config.ca,
        signal: deadline,
        headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${config.ttsKey}` },
      },
      resolve,
    );
    req.on('error', reject);
    req.setTimeout(7000, () => req.destroy(new Error('No speech data')));
    req.end(JSON.stringify({ text }));
  });
  try {
    if (res.statusCode !== 200) throw new Error('Speech unavailable');
    acceptFormat(res.headers);
    let bytes = 0;
    for await (const part of res) {
      deadline.throwIfAborted();
      bytes += part.length;
      if (bytes > 960000) throw new Error('Speech too long');
      await write(part);
    }
    if (!res.complete || bytes < 960 || bytes % 2) throw new Error('Incomplete speech');
  } finally {
    res.destroy();
  }
}
