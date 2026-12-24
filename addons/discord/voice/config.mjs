import { constants, openSync, fstatSync, readFileSync, closeSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { speechUrl } from './providers.mjs';

export function ownerFile(path, max = 16384) {
  if (!isAbsolute(path)) throw new Error('Absolute paths required');
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const st = fstatSync(fd);
    if (
      !st.isFile() ||
      st.uid !== process.getuid() ||
      st.mode & 0o077 ||
      st.size > max ||
      st.size === 0
    )
      throw new Error('Use private, owner-only files');
    return readFileSync(fd, 'utf8').trim();
  } finally {
    closeSync(fd);
  }
}
export function configFrom(path, listing = false) {
  const c = JSON.parse(ownerFile(path));
  if (!c || typeof c !== 'object' || Array.isArray(c)) throw new Error('Bad config');
  for (const k of ['guild', 'user', ...(listing ? [] : ['channel'])]) {
    if (
      typeof c[k] !== 'string' ||
      !/^[1-9][0-9]{16,19}$/.test(c[k]) ||
      BigInt(c[k]) > 2n ** 64n - 1n
    )
      throw new Error('Invalid Discord ID');
  }
  const botKey = ownerFile(c.botFile, 512);
  if (listing) return { guild: c.guild, user: c.user, botKey };
  if (
    typeof c.profile !== 'string' ||
    !/^[a-z0-9][a-z0-9_-]{0,63}$/.test(c.profile) ||
    !isAbsolute(c.chameleon) ||
    (c.threshold !== undefined &&
      (!Number.isInteger(c.threshold) || c.threshold < 100 || c.threshold > 8000))
  )
    throw new Error('Invalid profile, executable or level');
  speechUrl(c.stt, 'wss:');
  speechUrl(c.tts, 'https:');
  const ca = c.caFile ? ownerFile(c.caFile, 65536) : undefined;
  const sttKey = ownerFile(c.sttFile, 512),
    ttsKey = ownerFile(c.ttsFile, 512);
  if (
    [botKey, sttKey, ttsKey].some((k) => k.length < 20 || /\s/.test(k)) ||
    new Set([botKey, sttKey, ttsKey]).size !== 3
  )
    throw new Error('Use distinct credentials');
  return { ...c, botKey, sttKey, ttsKey, ca, clock: c.clock === true };
}
