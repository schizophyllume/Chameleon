import { phrases } from './audio.mjs';

export const approve = (line, id) => line === `allow ${id}`;
export function timeReply(data, id) {
  const parts = data?.result?.content;
  if (
    data?.jsonrpc !== '2.0' ||
    data.id !== id ||
    data.error ||
    data.result?.isError !== false ||
    !Array.isArray(parts) ||
    parts.length !== 1 ||
    parts[0].type !== 'text' ||
    typeof parts[0].text !== 'string' ||
    !/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(parts[0].text)
  )
    throw new Error('Clock result unavailable');
  return `The local time is ${parts[0].text}.`;
}
export class Turn {
  split = phrases();
  done = false;
  constructor(id, signal, say) {
    this.id = id;
    this.signal = signal;
    this.say = say;
  }
  receive(event) {
    if (this.signal.aborted || this.done || event.turn !== this.id) return;
    if (event.kind === 'error' || event.kind === 'denied') throw new Error('Turn declined');
    if (event.kind !== 'text' && event.kind !== 'done') throw new Error('Unexpected engine event');
    this.done = event.kind === 'done';
    for (const words of this.split(event.text ?? '', this.done)) this.say(words);
  }
}
