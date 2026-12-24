// The adapter in @discordjs/voice starts networking on the server update only.
// Hold it until we have the matching state, including when Discord sends it first.
export function pairUpdates(ids, methods, leave) {
  let state,
    server,
    ended = false;
  function fail() {
    if (!ended) {
      ended = true;
      leave();
    }
  }
  function deliver() {
    if (!ended && state && server) {
      methods.onVoiceStateUpdate(state);
      methods.onVoiceServerUpdate(server);
    }
  }
  return {
    ...methods,
    onVoiceStateUpdate(s) {
      if (ended) return;
      if (
        s.guild_id !== ids.guild ||
        s.channel_id !== ids.channel ||
        s.user_id !== ids.bot ||
        !s.session_id ||
        s.mute ||
        s.deaf ||
        s.self_deaf ||
        s.self_mute ||
        s.suppress
      )
        return fail();
      if (state) {
        if (s.session_id !== state.session_id) fail();
        return;
      }
      state = s;
      deliver();
    },
    onVoiceServerUpdate(s) {
      if (ended) return;
      if (server || s.guild_id !== ids.guild || !s.token || !s.endpoint) return fail();
      server = s;
      deliver();
    },
    destroy() {
      ended = true;
      methods.destroy?.();
    },
  };
}

export function alone(ids, states, joined) {
  const people = [...states].filter((s) => s.channelId === ids.channel);
  const human = people.find((s) => s.id === ids.user)?.member?.user;
  return (
    ids.user !== ids.bot &&
    human?.id === ids.user &&
    human.bot === false &&
    people.length === (joined ? 2 : 1) &&
    (!joined || people.some((s) => s.id === ids.bot))
  );
}

// Pinned library version: Ready alone doesn't imply a ready encrypted media session.
export function activeGroup(room, ids) {
  if (room.state.status !== 'ready' || !room.voicePrivacyCode) return false;
  const { code, dave } = room.state.networking.state;
  if (code !== 4 || !dave?.session?.ready || !(dave.protocolVersion > 0)) return false;
  const members = new Set(dave.session.getUserIds().map(String));
  return members.size === 2 && members.has(ids.bot) && members.has(ids.user);
}

export function bindingOK(ids, mapping, ssrc) {
  return (
    Number.isInteger(ssrc) && ssrc > 0 && mapping?.audioSSRC === ssrc && mapping.userId === ids.user
  );
}

export class VoiceGate {
  muted = false;
  closed = false;
  begin() {
    if (this.muted || this.closed) throw new Error('Not listening');
    this.stop();
    this.current = new AbortController();
    return this.current.signal;
  }
  stop() {
    this.current?.abort();
    this.current = null;
  }
  mute(on) {
    this.muted = on;
    if (on) this.stop();
  }
  close() {
    this.closed = true;
    this.stop();
  }
}
