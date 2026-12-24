import { activeGroup, bindingOK } from './room.mjs';
import { decode, idle } from './audio.mjs';
import Opus from 'opusscript';

export function safeRoom(room, ids, occupied) {
  try {
    return (
      occupied() &&
      activeGroup(room, ids) &&
      room.state.networking.state.dave.session.canPassthrough(ids.user) === false
    );
  } catch {
    return false;
  }
}

export class Media {
  closed = false;
  tail = Buffer.alloc(0);
  constructor(room, ids, occupied, leave) {
    Object.assign(this, { room, ids, occupied, leave });
  }
  valid = () => !this.closed && safeRoom(this.room, this.ids, this.occupied);
  output() {
    return {
      guard: this.valid,
      send: (packet) => this.room.playOpusPacket(packet),
      quiet: () => this.room.setSpeaking(false),
    };
  }
  open(loop) {
    if (!this.valid()) throw new Error('Unverified group');
    this.loop = loop;
    const receiver = this.room.receiver,
      map = receiver.ssrcMap;
    this.ssrc = map.get(this.ids.user)?.audioSSRC;
    this.decoder = new Opus(16000, 1, Opus.Application.VOIP);
    this.change = (before, after) => {
      if (this.closed) return;
      if (
        !after ||
        after.userId !== this.ids.user ||
        (before && before.userId !== after.userId) ||
        (this.ssrc && this.ssrc !== after.audioSSRC)
      )
        return this.leave();
      this.ssrc = after.audioSSRC;
    };
    map.on('update', this.change);
    map.on('delete', this.change);
    this.stream = receiver.subscribe(this.ids.user);
    this.stream.on('error', () => this.leave());
    this.stream.on('close', () => {
      if (!this.closed) this.leave();
    });
    this.stream.on('data', (packet) => {
      if (this.closed || loop.gate.muted) return;
      if (!this.valid() || !bindingOK(this.ids, map.get(this.ssrc), this.ssrc)) return this.leave();
      try {
        this.lastFrame = performance.now();
        const bytes = Buffer.concat([this.tail, decode(this.decoder, packet)]);
        let i = 0;
        for (; i + 640 <= bytes.length; i += 640) loop.frame(bytes.subarray(i, i + 640));
        this.tail = Buffer.from(bytes.subarray(i));
      } catch {
        this.leave();
      }
    });
    // Discord stops delivering packets at silence. Complete VAD without
    // mistaking one missing network packet for an end of speech.
    this.timer = setInterval(() => {
      if (this.closed) return;
      const now = performance.now();
      if (!this.valid() || idle(loop.last, now)) return this.leave();
      if (!loop.gate.muted && now - this.lastFrame > 60 && loop.vad?.frames) {
        try {
          loop.frame(Buffer.alloc(640));
        } catch {
          this.leave();
        }
      }
    }, 20);
  }
  reset() {
    this.tail = Buffer.alloc(0);
    this.lastFrame = undefined;
    this.decoder?.delete();
    this.decoder = new Opus(16000, 1, Opus.Application.VOIP);
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    clearInterval(this.timer);
    this.loop?.close();
    if (this.change) {
      this.room.receiver.ssrcMap.off('update', this.change);
      this.room.receiver.ssrcMap.off('delete', this.change);
    }
    this.stream?.destroy();
    this.decoder?.delete();
    this.tail = Buffer.alloc(0);
  }
}
