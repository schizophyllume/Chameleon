import { spawn } from 'node:child_process';
import { timeReply } from './turn.mjs';

export function limitedEnv(env) {
  const names = [
    'PATH',
    'HOME',
    'TMPDIR',
    'CHAMELEON_HOME',
    'XDG_RUNTIME_DIR',
    'DBUS_SESSION_BUS_ADDRESS',
    'LANG',
    'TZ',
  ];
  return Object.fromEntries(names.filter((k) => env[k]).map((k) => [k, env[k]]));
}
const failure = () => new Error('Voice engine unavailable');
const line = (data) => JSON.stringify(data) + '\n';

// One pair of anonymous pipes per call; no other connector can subscribe or inject.
export function connectAgent(config, onLost, env = limitedEnv(process.env)) {
  return new Promise((resolve, reject) => {
    const child = spawn(config.chameleon, ['voice-session', config.profile, config.user], {
      env,
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    let active,
      closed = false,
      ready = false,
      pending = '';
    const startup = setTimeout(fail, 19000);
    function close() {
      if (closed) return;
      closed = true;
      clearTimeout(startup);
      active?.finish(failure());
      child.stdin.end();
      const timer = setTimeout(() => {
        if (child.exitCode === null && !child.signalCode) child.kill();
      }, 1500);
      timer.unref();
      child.once('exit', () => clearTimeout(timer));
    }
    function fail() {
      if (closed) return;
      close();
      if (ready) onLost();
      else reject(failure());
    }
    child.on('error', fail);
    child.once('exit', fail);
    child.stdin.on('error', fail);
    child.stdout.on('error', fail);
    function final(id, text, signal, receive) {
      return new Promise((done, refuse) => {
        if (active || closed || signal.aborted || !Number.isSafeInteger(id) || text.length > 4096)
          return refuse(failure());
        const timer = setTimeout(() => {
          cancel();
        }, 35000);
        function finish(err) {
          if (active?.id !== id) return;
          active = undefined;
          clearTimeout(timer);
          signal.removeEventListener('abort', cancel);
          if (err) refuse(err);
          else done();
        }
        function cancel() {
          if (active?.id !== id) return;
          child.stdin.write(line({ kind: 'cancel', turn: id }));
          finish(failure());
        }
        active = { id, receive, finish };
        signal.addEventListener('abort', cancel, { once: true });
        if (!child.stdin.write(line({ kind: 'final', turn: id, text }))) fail();
      });
    }
    function parse(data) {
      if (!ready) {
        if (
          data.kind !== 'ready' ||
          data.version !== 1 ||
          data.speaker !== config.user ||
          data.agent !== config.profile
        )
          return fail();
        const endpoint = new URL(data.endpoint);
        if (
          endpoint.username ||
          endpoint.password ||
          endpoint.search ||
          endpoint.hash ||
          !(
            endpoint.protocol === 'https:' ||
            (endpoint.protocol === 'http:' &&
              ['localhost', '127.0.0.1'].includes(endpoint.hostname))
          )
        )
          return fail();
        const cut = (id) => {
          if (!closed && !active) child.stdin.write(line({ kind: 'cancel', turn: id }));
        };
        ready = true;
        clearTimeout(startup);
        resolve({ endpoint: data.endpoint, close, final, cut });
        return;
      }
      const calling = active;
      if (!calling || calling.id !== data.turn) return;
      if (!['clock', 'done', 'text'].includes(data.kind)) {
        calling.finish(failure());
        return;
      }
      calling.receive(data);
      if (data.kind !== 'text') calling.finish();
    }
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      pending += chunk;
      try {
        if (pending.length > 65536) return fail();
        let at;
        while (!closed && (at = pending.indexOf('\n')) >= 0) {
          const row = pending.slice(0, at);
          pending = pending.slice(at + 1);
          parse(JSON.parse(row));
        }
      } catch {
        fail();
      }
    });
  });
}

// Never forward a model-selected command, tool name, arguments or environment.
export function readClock(binary, id, signal, env = limitedEnv(process.env)) {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    const proc = spawn(binary, ['voice-clock'], {
      env,
      signal,
      timeout: 3000,
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    let reply = '';
    const fail = () => reject(failure());
    proc.on('error', fail);
    proc.stdin.on('error', fail);
    proc.stdout.on('data', (b) => {
      if (reply.length + b.length > 4096) {
        proc.kill();
        fail();
      } else reply += b;
    });
    proc.on('close', (code) => {
      if (signal.aborted || code !== 0) return fail();
      try {
        const [init, result, extra] = reply.trim().split('\n').map(JSON.parse);
        if (extra || init.id !== 0 || init.result.serverInfo.name !== 'voice') return fail();
        resolve(timeReply(result, id));
      } catch {
        fail();
      }
    });
    proc.stdin.end(
      line({
        jsonrpc: '2.0',
        method: 'initialize',
        id: 0,
        params: {
          protocolVersion: '2025-06-18',
          capabilities: {},
          clientInfo: { name: 'voice', version: '1' },
        },
      }) +
        line({ jsonrpc: '2.0', method: 'notifications/initialized' }) +
        line({
          jsonrpc: '2.0',
          method: 'tools/call',
          id,
          params: { name: 'clock', arguments: {} },
        }),
    );
  });
}
