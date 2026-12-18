'use strict';
// The coding sandbox's supervisor (spec-agent-execution §3).
//
// It exists so that a coding agent never runs inside the container that holds noevia's state,
// sessions and credentials — and so that noevia never needs a Docker socket to start one, which
// is the highest-severity finding `research-master-container.md` recorded.
//
// What it does is deliberately almost nothing: accept one connection, read one noevia line
// saying which worktree to run in, spawn the agent, and pipe. Everything after that first line
// is the ACP stream, byte for byte, in both directions. It makes no decisions about
// permissions, paths or tools — noevia does, at the other end of the pipe.
//
// What it does decide is what it will be told:
//   * `cwd` must resolve (realpath, so a symlink cannot point out) inside WORKSPACE_ROOT.
//   * Only an allowlisted set of environment variables is accepted, and nothing of this
//     process's own environment is passed on.
//   * One agent per connection; closing the connection kills that agent's process group.
//   * Its own limits (#115), not only the container's: at most `maxConnections` live connections
//     (CODE_SANDBOX_MAX_CONNECTIONS, default 4; more are refused with a JSON-RPC error), and an
//     agent running longer than `maxWallMs` (CODE_SANDBOX_MAX_WALL_MS, default 2 h) is stopped
//     — SIGTERM to its group, SIGKILL after the grace period.
//
// It listens on an internal network only. There is no authentication here on purpose: a
// deployment that lets anything but noevia reach this port has already lost, and a shared
// secret in an env var would suggest otherwise. The compose override is the control.
const net = require('node:net'), fs = require('node:fs'), path = require('node:path');
const { spawn, execFileSync } = require('node:child_process');

const MAX_START_LINE = 64 * 1024;
const DEFAULT_MAX_CONNECTIONS = 4;
const DEFAULT_MAX_WALL_MS = 2 * 60 * 60 * 1000;
const positive = (value, fallback) => { const n = Number(value); return Number.isFinite(n) && n > 0 ? Math.floor(n) : fallback; };
// Passed through when noevia sends them; everything else is dropped without comment.
const ALLOWED_ENV = new Set(['HOME', 'PATH', 'LANG', 'TMPDIR',
  'HTTP_PROXY', 'HTTPS_PROXY', 'http_proxy', 'https_proxy', 'NO_PROXY', 'CURL_HOME', 'WGETRC']);

/** Whether a real path is the real root or inside it: the pure half of insideRoot (#999). */
function containedJs(resolvedRoot, resolved) {
  const rel = path.relative(resolvedRoot, resolved);
  return !(rel !== '' && (rel.startsWith('..') || path.isAbsolute(rel)));
}

// Symlinks are the filesystem's: both sides are realpath'd here, and only the decision on the two
// real paths is `contained` (containedJs, or the Rust port under SANDBOX_BRIDGE_IMPL=rust).
function insideRoot(root, candidate, contained = containedJs) {
  let resolvedRoot, resolved;
  try { resolvedRoot = fs.realpathSync(root); } catch { return null; }
  try { resolved = fs.realpathSync(String(candidate || '')); } catch { return null; }
  if (!contained(resolvedRoot, resolved)) return null;
  return resolved;
}

function cleanEnv(env, fallbackHome = process.env.HOME) {
  const out = {};
  for (const [key, value] of Object.entries(env || {})) {
    if (ALLOWED_ENV.has(key) && typeof value === 'string' && value.length < 4096) out[key] = value;
  }
  // A harness with no HOME misbehaves in its own ways, so fall back to this container's own —
  // which is a tmpfs, inside the sandbox, and not the task's repository.
  if (!out.HOME && fallbackHome) out.HOME = fallbackHome;
  return out;
}

/**
 * The first line on a connection (#999 split it out of the socket handler, unchanged): `{ start:
 * false }` unless it is noevia's start message, else `String(start.cwd || '')` (null where that
 * throws, which insideRoot refuses as before) and the allowlisted env (no HOME fallback yet).
 */
function parseStartJs(line) {
  let start;
  try { start = JSON.parse(line); } catch { return { start: false }; }
  if (!start || start.noevia !== 'start') return { start: false };
  let cwd;
  try { cwd = String(start.cwd || ''); } catch { cwd = null; }
  return { start: true, cwd, env: cleanEnv(start.env, null) };
}

/**
 * @param {{command: string, args?: string[], root: string, spawnFn?: Function,
 *          log?: (line: string) => void, graceMs?: number}} deps
 */
const DEFAULT_REAPER_PATH = path.join(__dirname, 'session-reaper.py');
const DEFAULT_NONDUMPABLE_ADDON = path.join(__dirname, 'nondumpable.node');
const DEFAULT_PYTHON_BIN = '/usr/bin/python3';

function validateReaper(reaperPath, pythonBin) {
  let st;
  try { st = fs.lstatSync(reaperPath); } catch { return false; }
  if (!st.isFile() || st.isSymbolicLink()) return false;
  try { fs.accessSync(reaperPath, fs.constants.R_OK); } catch { return false; }
  let py;
  try { py = fs.statSync(pythonBin); } catch { return false; }
  return py.isFile() && (py.mode & 0o111) !== 0;
}

// Process-wide tracking so multiple createSupervisor() instances in one Node process
// never sweep each other's live session reapers.
const MODULE_ACTIVE_REAPERS = new Set();

/**
 * Multi-pass pidfd + starttime-verified orphan sweep via `python3 -I -S session-reaper.py --sweep`.
 * Never uses raw numeric `process.kill` (eliminating PID-reuse TOCTOU against sibling tasks).
 */
function enableNonDumpable(addonPath = DEFAULT_NONDUMPABLE_ADDON) {
  if (process.platform !== 'linux') return false;
  if (!addonPath || !path.isAbsolute(addonPath)) {
    throw new Error('nondumpable addon path must be absolute');
  }
  const st = fs.lstatSync(addonPath);
  if (!st.isFile() || st.isSymbolicLink()) {
    throw new Error('nondumpable addon must be a regular non-symlink file');
  }
  if ((st.mode & 0o022) !== 0) {
    throw new Error('nondumpable addon must not be group- or world-writable');
  }
  if (typeof process.geteuid === 'function' && process.geteuid() !== 0) {
    let writable = false;
    try { fs.accessSync(addonPath, fs.constants.W_OK); writable = true; } catch { /* expected EACCES */ }
    if (writable) {
      throw new Error('nondumpable addon must not be writable by the supervisor user');
    }
  }
  // Clear cache so repeated verification checks always invoke the native initializer.
  try { delete require.cache[require.resolve(addonPath)]; } catch { /* ignore */ }
  const mod = require(addonPath);
  if (!mod || typeof mod !== 'object' || mod.dumpable !== 0) {
    throw new Error('nondumpable addon did not confirm PR_GET_DUMPABLE === 0');
  }
  return true;
}

function sweepOrphans(supervisorPid, activeReapers = MODULE_ACTIVE_REAPERS, {
  reaperPath = DEFAULT_REAPER_PATH,
  pythonBin = DEFAULT_PYTHON_BIN,
  log = () => {},
} = {}) {
  if (process.platform !== 'linux') return [];
  if (!validateReaper(reaperPath, pythonBin)) return [];
  const exclude = Array.from(activeReapers || []).filter((n) => Number.isInteger(n) && n > 1).join(',');
  try {
    const out = execFileSync(pythonBin, [
      '-I', '-S', reaperPath, '--sweep',
      '--root-pid', String(supervisorPid),
      '--exclude', exclude,
    ], { encoding: 'utf8', timeout: 5000, stdio: ['ignore', 'pipe', 'pipe'] });
    const parsed = JSON.parse(String(out || '[]').trim() || '[]');
    return Array.isArray(parsed) ? parsed : [];
  } catch (err) {
    log(`orphan sweep failed closed: ${err && err.message ? err.message : String(err)}`);
    return [];
  }
}

function notifyGuardianOrSweep({
  env = process.env,
  ppid = process.ppid,
  killFn = process.kill.bind(process),
  sweepFn = () => [],
  log = () => {},
} = {}) {
  // When launched under `session-reaper.py --supervise-node`, the guardian parent holds
  // PR_SET_CHILD_SUBREAPER=1 (and is PID 1 in production containers). Signal it by its
  // explicit PID and NEVER fall back to an unsynchronized sweep against Node's own PID.
  if (env.NOEVIA_SUPERVISOR_GUARDIAN === '1') {
    const guardianPid = Number(env.NOEVIA_SUPERVISOR_GUARDIAN_PID);
    if (Number.isInteger(guardianPid) && guardianPid >= 1 && ppid === guardianPid) {
      try {
        killFn(guardianPid, 'SIGUSR1');
        return 'guardian';
      } catch (err) {
        log(`failed to signal guardian ${guardianPid}: ${err && err.message ? err.message : String(err)}`);
        return 'guardian-error';
      }
    }
    log(`guardian PID mismatch (ppid=${ppid}, expected=${env.NOEVIA_SUPERVISOR_GUARDIAN_PID}); skipping fallback sweep`);
    return 'mismatch';
  }
  // Outside guardian mode (standalone tests): run synchronously so spawnFn cannot
  // interleave with `--sweep` and `--exclude` matches MODULE_ACTIVE_REAPERS exactly.
  sweepFn();
  return 'sync-sweep';
}

function triggerGuardianOrSweep(reaperPath, pythonBin, log = () => {}) {
  if (process.platform !== 'linux') return;
  notifyGuardianOrSweep({
    env: process.env,
    ppid: process.ppid,
    killFn: process.kill.bind(process),
    sweepFn: () => sweepOrphans(process.pid, MODULE_ACTIVE_REAPERS, { reaperPath, pythonBin, log }),
    log,
  });
}

function createSupervisor({ command, args = [], root, spawnFn = spawn, log = () => {}, graceMs = 5000,
  maxConnections = DEFAULT_MAX_CONNECTIONS, maxWallMs = DEFAULT_MAX_WALL_MS, kill = process.kill.bind(process), bridgeImpl = 'js',
  useReaper = (process.platform === 'linux' && spawnFn === spawn),
  reaperPath = DEFAULT_REAPER_PATH, pythonBin = DEFAULT_PYTHON_BIN,
  reaperEscalationSlackMs = 2000,
  onOrphanSweep = () => triggerGuardianOrSweep(reaperPath, pythonBin, log) }) {
  // SANDBOX_BRIDGE_IMPL=rust (#999): the start line and insideRoot's decision through
  // sandbox-bridge.wasm, and the flag handed to the agent (pi-acp-bridge.cjs reads it). A module
  // that is missing or fails refuses the connection with one fixed message; nothing falls back.
  const rust = bridgeImpl === 'rust' ? require('./sandbox-bridge-wasm.cjs') : null;
  const parseStart = rust ? rust.parseStartRust : parseStartJs;
  const contained = rust ? rust.containedRust : containedJs;
  const cap = positive(maxConnections, DEFAULT_MAX_CONNECTIONS);
  const wall = positive(maxWallMs, DEFAULT_MAX_WALL_MS);
  let live = 0;
  const sockets = new Set();
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.setEncoding('utf8');
    if (live >= cap) {
      log(`refused: ${live} agents already running (limit ${cap})`);
      socket.on('error', () => {});
      socket.end(JSON.stringify({ jsonrpc: '2.0', id: null,
        error: { code: -32000, message: `The sandbox is already running ${cap} agents; try again when one finishes.` } }) + '\n');
      return;
    }
    live++;
    let counted = true;
    const release = () => { if (counted) { counted = false; live--; } };
    let wallTimer = null;
    // `pid` outlives `agent`: the agent exiting does not end its process group, and anything it
    // left running in the background must still be stopped when the connection goes.
    // `done` is set once this connection has been refused or its agent has gone; after that no
    // byte on the socket is read, buffered or allowed to start a second agent.
    let buffer = '', agent = null, pid = null, done = false, stopped = false, exited = false, swept = false, killTimer = null;

    const refuse = (reason) => {
      done = true;
      buffer = '';
      log(`refused: ${reason}`);
      // Answered in the agent's own language so the failure reaches the task as a message
      // rather than as a dead socket.
      socket.end(JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32000, message: reason } }) + '\n');
    };

    const stopAgent = () => {
      done = true;
      agent = null;
      if (wallTimer) { clearTimeout(wallTimer); wallTimer = null; }
      if (!pid || stopped) return;
      stopped = true;
      const targetPid = pid;
      if (useReaper) {
        if (exited) return;
        // Signal the per-task subreaper with SIGTERM so it tears down the full descendant tree
        // (including setsid/double-fork children) until ECHILD. Only escalate to SIGKILL if the
        // reaper itself fails to exit after graceMs + slack.
        try { kill(targetPid, 'SIGTERM'); } catch { /* ESRCH: reaper already gone */ }
        killTimer = setTimeout(() => {
          killTimer = null;
          if (exited) return;
          // Escalate to SIGKILL only; wait for child.on('exit') to confirm the reaper has
          // actually terminated and reparented any surviving children before removing it
          // from MODULE_ACTIVE_REAPERS, setting swept=true, and notifying the guardian.
          try { kill(targetPid, 'SIGKILL'); } catch { /* gone */ }
          try { kill(-targetPid, 'SIGKILL'); } catch { /* gone */ }
        }, Math.max(0, Number(graceMs) || 0) + Math.max(0, Number(reaperEscalationSlackMs) || 0));
        killTimer.unref?.();
        return;
      }
      const group = -targetPid;
      try { kill(group, 'SIGTERM'); } catch { /* ESRCH: the whole group is already gone */ }
      killTimer = setTimeout(() => {
        killTimer = null;
        try { kill(group, 'SIGKILL'); } catch { /* gone */ }
      }, graceMs);
      killTimer.unref?.();
    };

    socket.on('data', (chunk) => {
      if (done) return;
      if (agent) return agent.stdin.write(chunk);   // the ACP stream, untouched
      buffer += chunk;
      if (buffer.length > MAX_START_LINE) return refuse('start line too long');
      const end = buffer.indexOf('\n');
      if (end === -1) return;
      const line = buffer.slice(0, end);
      const rest = buffer.slice(end + 1);
      buffer = '';
      let start, cwd;
      try {
        start = parseStart(line);
        if (start.start) cwd = insideRoot(root, start.cwd, contained);
      } catch { return refuse('the sandbox bridge is unavailable'); }
      if (!start.start) return refuse('the first line must be noevia’s start message');
      if (!cwd) return refuse('that workspace is not inside this sandbox');

      const env = cleanEnv(start.env);
      if (rust) env.SANDBOX_BRIDGE_IMPL = 'rust';
      let spawnCmd = command;
      let spawnArgs = args;
      if (useReaper) {
        if (!validateReaper(reaperPath, pythonBin)) {
          return refuse('the sandbox session reaper is unavailable');
        }
        spawnCmd = pythonBin;
        spawnArgs = ['-I', '-S', reaperPath, '--grace-ms', String(Math.floor(Math.max(0, Number(graceMs) || 0))), '--', command, ...args];
      }
      const child = spawnFn(spawnCmd, spawnArgs, { cwd, env, stdio: ['pipe', 'pipe', 'pipe'], detached: true });
      agent = child;
      pid = child.pid || null;
      if (useReaper && pid) MODULE_ACTIVE_REAPERS.add(pid);
      log(`started ${command} in ${cwd}`);
      wallTimer = setTimeout(() => {
        wallTimer = null;
        log(`agent ran past its ${wall} ms limit; stopping it`);
        stopAgent();
        if (!socket.destroyed) {
          socket.end(JSON.stringify({ jsonrpc: '2.0', id: null,
            error: { code: -32000, message: 'The agent ran past the sandbox time limit and was stopped.' } }) + '\n');
        }
      }, wall);
      wallTimer.unref?.();
      child.stdin.on('error', () => { /* the agent closed its stdin; exit/close handles the rest */ });
      child.stdout.on('data', (out) => socket.write(out));
      child.stderr.setEncoding('utf8');
      child.stderr.on('data', (out) => log(`agent: ${String(out).slice(0, 2000).trimEnd()}`));
      child.on('error', (error) => { exited = true; if (useReaper && pid) MODULE_ACTIVE_REAPERS.delete(pid); release(); log(`agent failed: ${error.message}`); stopAgent(); socket.destroy(); });
      child.on('exit', (code, sig) => {
        exited = true;
        if (killTimer) { clearTimeout(killTimer); killTimer = null; }
        if (useReaper && pid) {
          MODULE_ACTIVE_REAPERS.delete(pid);
          // If the reaper died from a signal (e.g. SIGKILL by a hostile child or SIGABRT
          // on teardown cap), trigger the supervisor/guardian orphan sweep immediately.
          if (sig && !swept) { swept = true; onOrphanSweep(); }
          release();
        }
        log(`agent exited (${sig || code})`);
        // Its children may still be running in its group; stop them now, not only at close.
        stopAgent();
        socket.end();
      });
      if (rest) child.stdin.write(rest);
    });

    // The connection IS the lifetime. noevia hanging up, the task being cancelled and the web
    // container restarting all look the same from here, and all mean: stop the agent.
    socket.on('close', () => { if (!useReaper || !pid || exited) release(); stopAgent(); });
    socket.on('error', () => { stopAgent(); socket.destroy(); });
  });

  return { server, live: () => live, listen: (port, host = '0.0.0.0') => new Promise((r) => server.listen(port, host, () => r(server.address()))),
    // net.Server has no closeAllConnections: every socket is tracked and destroyed here, so
    // close() cannot wait forever on a connection whose agent never exits.
    close: () => new Promise((r) => { for (const s of sockets) s.destroy(); server.close(() => r()); }) };
}

module.exports = { createSupervisor, insideRoot, containedJs, parseStartJs, cleanEnv, ALLOWED_ENV, DEFAULT_MAX_CONNECTIONS, DEFAULT_MAX_WALL_MS, sweepOrphans, validateReaper, notifyGuardianOrSweep, enableNonDumpable };

if (require.main === module) {
  let nonDumpableAddon = DEFAULT_NONDUMPABLE_ADDON;
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--nondumpable-addon' && i + 1 < argv.length) {
      nonDumpableAddon = argv[i + 1];
      i++;
    } else {
      console.error(`code-sandbox: unexpected argument: ${argv[i]}`);
      process.exit(2);
    }
  }
  const command = process.env.CODE_HARNESS_COMMAND;
  const root = process.env.WORKSPACE_ROOT;
  if (!command || !root) {
    console.error('code-sandbox: CODE_HARNESS_COMMAND and WORKSPACE_ROOT are required');
    process.exit(2);
  }
  if (process.platform === 'linux' && !validateReaper(DEFAULT_REAPER_PATH, DEFAULT_PYTHON_BIN)) {
    console.error('code-sandbox: session-reaper.py or /usr/bin/python3 is unavailable');
    process.exit(2);
  }
  const log = (line) => console.log(`[code-sandbox] ${line}`);
  let bridgeImpl = 'js';
  if (process.env.SANDBOX_BRIDGE_IMPL !== undefined) {
    const rust = require('./sandbox-bridge-wasm.cjs');
    bridgeImpl = rust.resolveImpl(process.env.SANDBOX_BRIDGE_IMPL, log);
    if (bridgeImpl === 'rust') {
      try { rust.ensure(); log('SANDBOX_BRIDGE_IMPL=rust: sandbox-bridge.wasm loaded'); } catch {
        // Like a missing CODE_HARNESS_COMMAND: a sandbox that cannot do what it was configured to
        // do does not start (connections would also be refused, per connection, if it got here).
        console.error('code-sandbox: SANDBOX_BRIDGE_IMPL=rust but sandbox-bridge.wasm is unavailable (missing, or not the pinned module)');
        process.exit(2);
      }
    }
  }
  if (process.platform === 'linux') {
    try {
      enableNonDumpable(nonDumpableAddon);
    } catch (err) {
      console.error(`code-sandbox: failed to set PR_SET_DUMPABLE=0: ${err && err.message ? err.message : String(err)}`);
      process.exit(2);
    }
  }
  const { listen } = createSupervisor({ command, args: String(process.env.CODE_HARNESS_ARGS || '').split(' ').filter(Boolean),
    root, log, bridgeImpl,
    maxConnections: positive(process.env.CODE_SANDBOX_MAX_CONNECTIONS, DEFAULT_MAX_CONNECTIONS),
    maxWallMs: positive(process.env.CODE_SANDBOX_MAX_WALL_MS, DEFAULT_MAX_WALL_MS) });
  listen(Number(process.env.PORT || 8030)).then((address) => {
    console.log(`[code-sandbox] listening on ${address.address}:${address.port}, workspaces under ${root}`);
  });
}
