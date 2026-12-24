import { VoiceGate } from './room.mjs';
import { play, Utterance, Synthesis, samples } from './audio.mjs';
import { synthesize, transcribe } from './providers.mjs';
import { Turn, approve } from './turn.mjs';
import { readClock } from './agent.mjs';

export class Loop {
  gate = new VoiceGate();
  seq = 0;
  last = performance.now();
  constructor({ agent, config, output, status, listen = transcribe, speak = synthesize }) {
    Object.assign(this, { agent, config, output, status, listen, speak });
    this.vad = new Utterance(
      {
        start: () => this.start(),
        send: (b) => this.stt?.send(b),
        end: () => {
          this.stt?.end();
          this.stt = null;
        },
      },
      config.threshold,
    );
  }
  start() {
    const signal = this.gate.begin();
    this.last = performance.now();
    let sent = false;
    const id = ++this.seq;
    this.status('Listening');
    this.stt = this.listen(
      this.config,
      signal,
      (text) => {
        if (sent || signal.aborted || !text.trim()) return;
        sent = true;
        this.respond(id, text, signal).catch(() => this.fail(signal));
      },
      () => this.fail(signal),
    );
  }
  fail(signal) {
    if (!signal.aborted) {
      this.stop();
      this.status('Turn stopped: check speech service, agent or wake policy.');
    }
  }
  async respond(id, text, signal) {
    this.status('Thinking');
    const final = performance.now(),
      last = this.last;
    let firstPhrase, firstPCM, firstPacket;
    const tx = play(
      {
        ...this.output,
        send: (b) => {
          const sent = this.output.send(b);
          if (sent !== false && !firstPacket) {
            firstPacket = performance.now();
            this.status(
              `Turn ${id}: last voice → final ${Math.round(final - last)} ms; final → phrase ${Math.round(firstPhrase - final)} ms; phrase → PCM ${Math.round(firstPCM - firstPhrase)} ms; voice → first packet ${Math.round(firstPacket - last)} ms`,
            );
          }
          return sent;
        },
      },
      signal,
    );
    // A completed model response isn't a delivered response. Forget the cut
    // context if the caller interrupts during playback or approval.
    const cut = () => this.agent.cut?.(id);
    try {
      const speech = new Synthesis(
        async (words, sig) => {
          firstPhrase ??= performance.now();
          this.status('Speaking');
          await this.speak(this.config, words, sig, (part) => {
            firstPCM ??= performance.now();
            return tx.write(part);
          });
        },
        signal,
        () => this.fail(signal),
      );
      const turn = new Turn(id, signal, (t) => speech.add(t));
      let clock = false;
      await this.agent.final(id, text, signal, (event) => {
        if (event.turn !== id || signal.aborted) return;
        if (event.kind === 'clock') clock = true;
        else turn.receive(event);
      });
      signal.throwIfAborted();
      signal.addEventListener('abort', cut, { once: true });
      if (clock) {
        if (!this.config.clock || !(await this.permission(id, signal))) {
          this.status('Clock denied');
          return;
        }
        signal.throwIfAborted();
        const answer = await readClock(this.config.chameleon, id, signal);
        signal.throwIfAborted();
        speech.add(answer);
      }
      await speech.drain();
      await tx.finish();
      if (!signal.aborted) this.status('Listening');
    } finally {
      signal.removeEventListener('abort', cut);
      tx.dispose();
    }
  }
  permission(id, signal) {
    this.status(`Allow read-only clock? Type allow ${id} or deny.`);
    return new Promise((resolve) => {
      const timer = setTimeout(deny, 20000);
      function deny() {
        finish(false);
      }
      const finish = (allowed) => {
        this.answer = null;
        clearTimeout(timer);
        signal.removeEventListener('abort', deny);
        resolve(allowed);
      };
      this.answer = (line) => finish(approve(line, id));
      signal.addEventListener('abort', deny, { once: true });
    });
  }
  frame(pcm) {
    if (this.gate.closed || this.gate.muted) return;
    if (samples(pcm) >= this.vad.threshold) this.last = performance.now();
    this.vad.push(pcm);
  }
  stop() {
    this.gate.stop();
    this.stt = null;
    this.vad.reset();
  }
  mute(on) {
    this.stop();
    this.gate.mute(on);
    this.status(on ? 'Muted' : 'Listening');
  }
  close() {
    this.gate.close();
    this.stop();
  }
}
