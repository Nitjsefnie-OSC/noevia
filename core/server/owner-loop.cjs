'use strict';
// Local owner-account loop — Slice 1 skeleton (Spec v2.1, default-off).
//
// Dedicated front-only entry: POST /internal/owner-loop/turn.
// - Never mounted inside rust-chat-turn.cjs createTurnBridge.accept.
// - First check in the handler is trustedLoopAuthority (loopback peer, no client-ip/xff headers,
//   Host on loopback arrival port, constant-time compare against the dedicated loop secret read
//   once from NOEVIA_OWNER_LOOP_SECRET_FD).
// - Independently enforces NOEVIA_OWNER_LOOP=1, strict request schema, sticky off-flag (O_NOFOLLOW,
//   any non-ENOENT = off), positive enable marker (outside UI_DATA_DIR / backups, O_NOFOLLOW;
//   mode 0600 is hygiene only — same-UID processes in the container are not separated by file modes),
//   Code not in spawn mode, and NOEVIA_OWNER_LOOP_USER active admin (live DB check, no fallback).
// - Slice 1 makes NO model calls and accesses NO Diary data: returns 501 { ok: false, reason: 'not-implemented' }
//   once all gates pass.

const fs = require('node:fs');
const path = require('node:path');
const { LOOPBACK, loopbackAuthority, sameSecret } = require('./trusted-front.cjs');

const PATH = '/internal/owner-loop/turn';
const SECRET_HEADER = 'x-noevia-owner-loop-secret';
const HEADER_PREFIX = 'x-noevia-owner-loop';
const MAX_SECRET_BYTES = 4096;
const MAX_BODY_BYTES = 16 * 1024;
const MAX_PROMPT_BYTES = 8 * 1024;
const VISIBLE_ASCII_SECRET = /^[\x21-\x7e]{32,512}$/;
const RUN_ID_RE = /^[A-Za-z0-9-]{1,64}$/;
const MODEL_ID_RE = /^[\x21-\x7e]{1,256}$/;

/** Closed enum of reason codes returned by the owner-loop module (Spec §7, §8). */
const REASON_CODES = Object.freeze({
  DISABLED: 'disabled',
  NOT_ENABLED: 'not-enabled',
  OFF: 'off',
  SECRET: 'secret',
  ACCOUNT: 'account',
  UNTRUSTED_PROCESS: 'untrusted-process',
  NOT_LOCAL: 'not-local',
  MODEL_CHANGED: 'model-changed',
  NO_MODEL: 'no-model',
  GATE_BUSY: 'gate-busy',
  MAINTENANCE: 'maintenance',
  HELD: 'held',
  QUIET_WINDOW: 'quiet-window',
  MARK: 'mark',
  NAME_COLLISION: 'name-collision',
  WRITE_REFUSED: 'write-refused',
  BAD_TOOL_CALL: 'bad-tool-call',
  BAD_OUTPUT: 'bad-output',
  BUDGET: 'budget',
  DIARY_OFF: 'diary-off',
  BAD_REQUEST: 'bad-request',
  CONFIG: 'config',
  INTERNAL: 'internal',
  NOT_IMPLEMENTED: 'not-implemented',
  LEDGER: 'ledger',
  MAX_PER_DAY: 'max-per-day',
  MIN_SPACING: 'min-spacing',
});

const REASON_CODE_SET = new Set(Object.values(REASON_CODES));

/** Failures that automatically trip the sticky off-flag (Spec §6.5 item 2). */
const AUTO_OFF_REASONS = new Set([
  REASON_CODES.NOT_LOCAL,
  REASON_CODES.ACCOUNT,
  REASON_CODES.MARK,
  REASON_CODES.SECRET,
  REASON_CODES.UNTRUSTED_PROCESS,
  REASON_CODES.NAME_COLLISION,
  REASON_CODES.LEDGER,
  REASON_CODES.INTERNAL,
]);

const ALLOWED_BODY_KEYS = Object.freeze(['v', 'run', 'phase', 'prompt', 'model']);
const ALLOWED_BODY_KEY_SET = new Set(ALLOWED_BODY_KEYS);
const ALLOWED_PHASES = new Set(['private', 'open']);

const O_NOFOLLOW = fs.constants.O_NOFOLLOW || 0;
const O_CLOEXEC = fs.constants.O_CLOEXEC || 0;
const O_NONBLOCK = fs.constants.O_NONBLOCK || 0;

function readFdBounded(fd) {
  const chunks = [];
  let total = 0;
  const buf = Buffer.alloc(1024);
  let combined = null;
  try {
    // Spec v2.5 C5: loop secret FD MUST be a pipe (fstat S_ISFIFO).
    // Refuse regular files, sockets, ttys, and any other descriptor type.
    const st = fs.fstatSync(fd);
    if (!st.isFIFO()) {
      const err = new Error('loop secret fd must be a pipe (S_ISFIFO)');
      err.code = 'ENOTFIFO';
      throw err;
    }
    while (true) {
      let n = 0;
      try {
        n = fs.readSync(fd, buf, 0, buf.length, null);
      } catch (err) {
        if (err && (err.code === 'EINTR' || err.code === 'EAGAIN')) continue;
        throw err;
      }
      if (n === 0) break;
      total += n;
      if (total > MAX_SECRET_BYTES) throw new Error('loop secret exceeds maximum length');
      chunks.push(Buffer.from(buf.subarray(0, n)));
    }
    combined = Buffer.concat(chunks);
    return combined.toString('utf8').replace(/[\r\n]+$/, '');
  } finally {
    buf.fill(0);
    for (const c of chunks) c.fill(0);
    if (combined) combined.fill(0);
    try { fs.closeSync(fd); } catch { /* already closed */ }
  }
}

/**
 * Reads the dedicated owner-loop secret ONCE from NOEVIA_OWNER_LOOP_SECRET_FD (inherited kernel
 * pipe), closing the descriptor unconditionally, and deletes all NOEVIA_OWNER_LOOP_SECRET* keys
 * from `env`. Pipe-only (Spec v2.4 B1): if NOEVIA_OWNER_LOOP_SECRET or NOEVIA_OWNER_LOOP_SECRET_FILE
 * is set in `env`, closes any inherited fd, logs only a reason code (`reason=secret`), and refuses
 * (returns '') so the loop cannot run.
 */
function takeLoopSecretFromEnv(env = process.env, logLine = (line) => { try { fs.writeSync(2, `${line}\n`); } catch { /* ignore */ } }) {
  const hasForbiddenEnv = Object.prototype.hasOwnProperty.call(env, 'NOEVIA_OWNER_LOOP_SECRET')
    || Object.prototype.hasOwnProperty.call(env, 'NOEVIA_OWNER_LOOP_SECRET_FILE');
  const rawFd = env.NOEVIA_OWNER_LOOP_SECRET_FD;
  delete env.NOEVIA_OWNER_LOOP_SECRET_FD;
  delete env.NOEVIA_OWNER_LOOP_SECRET;
  delete env.NOEVIA_OWNER_LOOP_SECRET_FILE;

  const parseFd = (raw) => {
    if (raw === undefined || raw === '') return null;
    const str = String(raw);
    if (!/^[1-9][0-9]*$/.test(str)) return null;
    const num = Number(str);
    return Number.isSafeInteger(num) && num >= 3 ? num : null;
  };
  const fd = parseFd(rawFd);
  // A value is there but is not a usable descriptor number (0-2, not a number, ...): refuse by name,
  // the same line the front logs for a bad value.
  const fdUnparsable = fd === null && rawFd !== undefined && rawFd !== '';

  if (hasForbiddenEnv) {
    if (fd !== null) {
      try { fs.closeSync(fd); } catch { /* already closed */ }
    }
    try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
    return '';
  }
  if (fd === null) {
    if (fdUnparsable) {
      try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
    }
    return '';
  }
  try {
    const secret = readFdBounded(fd);
    if (VISIBLE_ASCII_SECRET.test(secret)) return secret;
  } catch {
    // fall through to closed refusal below
  }
  try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
  return '';
}

/** Strips any x-noevia-owner-loop* header (defence in depth on /internal/chat/turn, Spec §1.2 item 6). */
function stripOwnerLoopHeaders(headers) {
  if (!headers || typeof headers !== 'object') return 0;
  let removed = 0;
  for (const key of Object.keys(headers)) {
    if (key.toLowerCase().startsWith(HEADER_PREFIX)) {
      delete headers[key];
      removed += 1;
    }
  }
  return removed;
}

function hasExplicitArrivalPort(hostHeader, localPort) {
  if (typeof hostHeader !== 'string' || !Number.isInteger(localPort) || localPort <= 0) {
    return false;
  }
  const h = hostHeader.trim().toLowerCase();
  const suffix = `:${localPort}`;
  return h === `127.0.0.1${suffix}` || h === `[::1]${suffix}` || h === `localhost${suffix}`;
}

/** Dedicated loopback authority check (Spec §1.2 item 2). Requires explicit arrival port on Host. */
function trustedLoopAuthority(req, secret) {
  if (!secret || typeof secret !== 'string') return false;
  return LOOPBACK.test(req.socket?.remoteAddress || '')
    && !req.headers['x-noevia-client-ip']
    && !req.headers['x-forwarded-for']
    && hasExplicitArrivalPort(req.headers.host, req.socket?.localPort)
    && loopbackAuthority(req.headers.host, req.socket?.localPort)
    && sameSecret(req.headers[SECRET_HEADER], secret);
}

function canonicalizeDeepest(p) {
  const norm = path.resolve(p);
  try { return fs.realpathSync(norm); } catch { /* walk up */ }
  const suffix = [];
  let cur = norm;
  while (true) {
    const parent = path.dirname(cur);
    if (parent === cur) return norm;
    suffix.push(path.basename(cur));
    try {
      const realParent = fs.realpathSync(parent);
      return path.join(realParent, ...suffix.reverse());
    } catch {
      cur = parent;
    }
  }
}

function isEqualOrInside(candidate, base) {
  if (!candidate || !base) return false;
  const cLex = path.resolve(candidate);
  const bLex = path.resolve(base);
  const relLex = path.relative(bLex, cLex);
  if (relLex === '' || (!relLex.startsWith('..') && !path.isAbsolute(relLex))) return true;
  const cReal = canonicalizeDeepest(candidate);
  const bReal = canonicalizeDeepest(base);
  const relReal = path.relative(bReal, cReal);
  return relReal === '' || (!relReal.startsWith('..') && !path.isAbsolute(relReal));
}

/**
 * Resolves the explicit state directory holding `enabled` and `off` (Spec §6.5, F1).
 * Must be set explicitly via NOEVIA_OWNER_LOOP_STATE_DIR (no default — must live on a dedicated
 * named volume outside UI_DATA_DIR / backups, writable by the web UID). Returns null if unset or
 * misconfigured (fail closed).
 */
function resolveStateDir(env = process.env, dataDir = '') {
  const raw = String(env.NOEVIA_OWNER_LOOP_STATE_DIR || '').trim();
  if (!raw || raw.includes('\0') || !path.isAbsolute(raw)) return null;
  const normalized = path.resolve(raw);
  if (dataDir && isEqualOrInside(normalized, dataDir)) return null;
  return normalized;
}

function isSafeRealDirectory(dir) {
  if (!dir || !path.isAbsolute(dir)) return false;
  try {
    const st = fs.lstatSync(dir);
    return st.isDirectory() && !st.isSymbolicLink();
  } catch {
    return false;
  }
}

/**
 * Sticky off-flag check (Spec §6.5 item 2).
 * Opens `<stateDir>/off` with O_NOFOLLOW; ONLY ENOENT (inside a real non-symlink stateDir)
 * counts as not-off. Any other error (symlink ELOOP, EACCES, missing/unreadable stateDir) = off.
 */
function checkStickyOff(stateDir) {
  if (!stateDir) return { off: true, reason: REASON_CODES.OFF };
  let dirSt;
  try {
    dirSt = fs.lstatSync(stateDir);
  } catch (err) {
    // Missing stateDir cannot have an enabled marker either; fail closed as off when unreadable.
    if (err && err.code === 'ENOENT') return { off: false, missingDir: true };
    return { off: true, reason: REASON_CODES.OFF };
  }
  if (!dirSt.isDirectory() || dirSt.isSymbolicLink()) {
    return { off: true, reason: REASON_CODES.OFF };
  }
  const offPath = path.join(stateDir, 'off');
  let fd;
  try {
    fd = fs.openSync(offPath, fs.constants.O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    const st = fs.fstatSync(fd);
    if (!st.isFile()) return { off: true, reason: REASON_CODES.OFF };
    const buf = Buffer.alloc(4096);
    const n = fs.readSync(fd, buf, 0, buf.length, 0);
    let reason = REASON_CODES.OFF;
    try {
      const parsed = JSON.parse(buf.subarray(0, n).toString('utf8'));
      if (parsed && typeof parsed.reason === 'string' && REASON_CODE_SET.has(parsed.reason)) {
        reason = parsed.reason;
      }
    } catch { /* non-JSON or unknown content maps to closed enum 'off' */ }
    return { off: true, reason };
  } catch (err) {
    if (err && err.code === 'ENOENT') return { off: false };
    return { off: true, reason: REASON_CODES.OFF };
  } finally {
    if (fd !== undefined) {
      try { fs.closeSync(fd); } catch { /* ignore */ }
    }
  }
}

/**
 * Positive enable marker check (Spec §6.5 item 1).
 * Requires a real non-symlink stateDir and a regular non-symlink `enabled` file (0600 hygiene check only; same-UID processes are not separated by file modes).
 */
function checkEnableMarker(stateDir) {
  if (!isSafeRealDirectory(stateDir)) return { enabled: false };
  const enabledPath = path.join(stateDir, 'enabled');
  let fd;
  try {
    fd = fs.openSync(enabledPath, fs.constants.O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    const st = fs.fstatSync(fd);
    if (!st.isFile() || (st.mode & 0o077) !== 0 || st.size === 0 || st.size > 4096) {
      return { enabled: false };
    }
    return { enabled: true };
  } catch {
    return { enabled: false };
  } finally {
    if (fd !== undefined) {
      try { fs.closeSync(fd); } catch { /* ignore */ }
    }
  }
}

/** Writes the sticky off-flag with O_NOFOLLOW, mode 0600, enum reason only (no free text). */
function setStickyOff(stateDir, reason = REASON_CODES.OFF) {
  if (!isSafeRealDirectory(stateDir)) return false;
  const safeReason = REASON_CODE_SET.has(reason) ? reason : REASON_CODES.INTERNAL;
  const offPath = path.join(stateDir, 'off');
  let fd;
  try {
    const flags = fs.constants.O_CREAT | fs.constants.O_WRONLY | fs.constants.O_TRUNC | O_NOFOLLOW | O_CLOEXEC;
    fd = fs.openSync(offPath, flags, 0o600);
    const payload = JSON.stringify({ v: 1, reason: safeReason, at: Date.now() }) + '\n';
    fs.writeSync(fd, payload, 0, 'utf8');
    fs.fsyncSync(fd);
    return true;
  } catch {
    return false;
  } finally {
    if (fd !== undefined) {
      try { fs.closeSync(fd); } catch { /* ignore */ }
    }
  }
}

function isCodeSpawnMode(env = process.env) {
  const cmd = String(env.CODE_HARNESS_COMMAND || '').trim();
  const endpoint = String(env.CODE_HARNESS_ENDPOINT || '').trim();
  return cmd.length > 0 && endpoint.length === 0;
}

/** Strict request body schema (Spec §1.2 item 4). Unknown key = bad-request. */
function validateTurnBody(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  const keys = Object.keys(raw);
  if (keys.length !== ALLOWED_BODY_KEYS.length) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  for (const k of keys) {
    if (!ALLOWED_BODY_KEY_SET.has(k)) {
      return { ok: false, reason: REASON_CODES.BAD_REQUEST };
    }
  }
  const { v, run, phase, prompt, model } = raw;
  if (v !== 1) return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  if (typeof run !== 'string' || !RUN_ID_RE.test(run)) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  if (typeof phase !== 'string' || !ALLOWED_PHASES.has(phase)) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  if (typeof prompt !== 'string' || prompt.trim().length === 0 || Buffer.byteLength(prompt, 'utf8') > MAX_PROMPT_BYTES) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  if (typeof model !== 'string' || !MODEL_ID_RE.test(model)) {
    return { ok: false, reason: REASON_CODES.BAD_REQUEST };
  }
  return { ok: true, value: { v, run, phase, prompt, model } };
}

/** Live active-administrator check against authService.db (Spec §1.2 item 3). No fallback. */
function isActiveAdminOwner(authService, userId) {
  if (!userId || typeof userId !== 'string' || !authService || !authService.db) return false;
  try {
    const row = authService.db
      .prepare('SELECT id, role, disabled_at FROM users WHERE id = ?')
      .get(userId);
    return !!(row && row.role === 'admin' && !row.disabled_at);
  } catch {
    return false;
  }
}

/**
 * Evaluates all Core-side preconditions for a turn (re-runnable before every round/tool call in Slice 2).
 * Returns `{ ok: true, ownerId, stateDir }` or `{ ok: false, reason, status }`.
 */
function checkTurnGates({ env = process.env, dataDir = '', authService, secret, autoSetOff = true }) {
  if (String(env.NOEVIA_OWNER_LOOP || '') !== '1') {
    return { ok: false, status: 403, reason: REASON_CODES.DISABLED };
  }
  const stateDir = resolveStateDir(env, dataDir);
  if (!secret || typeof secret !== 'string') {
    if (autoSetOff && stateDir) setStickyOff(stateDir, REASON_CODES.SECRET);
    return { ok: false, status: 403, reason: REASON_CODES.SECRET };
  }
  if (!stateDir) {
    return { ok: false, status: 403, reason: REASON_CODES.CONFIG };
  }
  const offState = checkStickyOff(stateDir);
  if (offState.off) {
    return { ok: false, status: 403, reason: REASON_CODES.OFF };
  }
  const enabledState = checkEnableMarker(stateDir);
  if (!enabledState.enabled) {
    return { ok: false, status: 403, reason: REASON_CODES.NOT_ENABLED };
  }
  if (isCodeSpawnMode(env)) {
    if (autoSetOff && stateDir) setStickyOff(stateDir, REASON_CODES.UNTRUSTED_PROCESS);
    return { ok: false, status: 403, reason: REASON_CODES.UNTRUSTED_PROCESS };
  }
  const ownerId = String(env.NOEVIA_OWNER_LOOP_USER || '').trim();
  if (!ownerId || !isActiveAdminOwner(authService, ownerId)) {
    if (autoSetOff && stateDir) setStickyOff(stateDir, REASON_CODES.ACCOUNT);
    return { ok: false, status: 403, reason: REASON_CODES.ACCOUNT };
  }
  return { ok: true, ownerId, stateDir };
}

function defaultJson(res, status, payload) {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Content-Length': Buffer.byteLength(body),
  });
  res.end(body);
}

function readCappedBody(req, cap) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    let settled = false;
    const fail = (err) => {
      if (settled) return;
      settled = true;
      reject(err);
    };
    req.on('data', (chunk) => {
      if (settled) return;
      total += chunk.length;
      if (total > cap) {
        req.resume();
        fail(Object.assign(new Error('body too large'), { code: 'TOO_LARGE' }));
        return;
      }
      chunks.push(chunk);
    });
    req.on('end', () => {
      if (settled) return;
      try {
        const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8'));
        settled = true;
        resolve(parsed);
      } catch {
        fail(Object.assign(new Error('invalid json'), { code: 'BAD_JSON' }));
      }
    });
    req.on('error', fail);
  });
}

/**
 * Creates the POST /internal/owner-loop/turn handler registered in index.cjs handleRequestInner.
 * Returns `true` when it handled the request, `false` for any other path.
 */
function createOwnerLoopRoute({ secret, env = process.env, dataDir = '', authService, json = defaultJson, log = () => {} }) {
  return async function handleOwnerLoop(req, res) {
    const [pathname] = String(req.url || '').split('?');
    if (pathname !== PATH) return false;

    // 1. Authority check is the FIRST thing in the handler and the ONLY thing that refuses
    // public/proxied requests (Spec §1.2 item 2, AT-1, AT-45).
    if (!trustedLoopAuthority(req, secret) || req.method !== 'POST') {
      json(res, 404, { error: 'Not found' });
      return true;
    }

    const refuse = (status, reason) => {
      const code = REASON_CODE_SET.has(reason) ? reason : REASON_CODES.INTERNAL;
      try { log({ event: 'owner_loop.refused', reason: code }); } catch { /* never leak */ }
      json(res, status, { ok: false, reason: code });
      return true;
    };

    try {
      // 2. Core switch check before touching body/filesystem.
      if (String(env.NOEVIA_OWNER_LOOP || '') !== '1') {
        return refuse(403, REASON_CODES.DISABLED);
      }

      // 3. Strict schema check (unknown key = 400 bad-request).
      let rawBody;
      try {
        rawBody = await readCappedBody(req, MAX_BODY_BYTES);
      } catch (err) {
        if (err && err.code === 'TOO_LARGE' && typeof res.setHeader === 'function') {
          res.setHeader('Connection', 'close');
        }
        return refuse(400, REASON_CODES.BAD_REQUEST);
      }
      const parsed = validateTurnBody(rawBody);
      if (!parsed.ok) {
        return refuse(400, parsed.reason);
      }

      // 4. Independent Core gates: sticky off-flag, enable marker, untrusted-process, active admin.
      const gate = checkTurnGates({ env, dataDir, authService, secret, autoSetOff: true });
      if (!gate.ok) {
        return refuse(gate.status, gate.reason);
      }

      // 5. Slice 1 skeleton: no model calls or tool execution yet.
      try { log({ event: 'owner_loop.skeleton', run: parsed.value.run, phase: parsed.value.phase, reason: REASON_CODES.NOT_IMPLEMENTED }); } catch { /* ignore */ }
      json(res, 501, {
        ok: false,
        reason: REASON_CODES.NOT_IMPLEMENTED,
        v: 1,
        run: parsed.value.run,
        phase: parsed.value.phase,
      });
      return true;
    } catch {
      // Spec §5.4: never leak stack traces or request text; auto-trip sticky off-flag on internal error.
      const stateDir = resolveStateDir(env, dataDir);
      if (stateDir) setStickyOff(stateDir, REASON_CODES.INTERNAL);
      return refuse(500, REASON_CODES.INTERNAL);
    }
  };
}

module.exports = {
  PATH,
  SECRET_HEADER,
  HEADER_PREFIX,
  MAX_BODY_BYTES,
  MAX_PROMPT_BYTES,
  REASON_CODES,
  REASON_CODE_SET,
  AUTO_OFF_REASONS,
  ALLOWED_BODY_KEYS,
  takeLoopSecretFromEnv,
  stripOwnerLoopHeaders,
  trustedLoopAuthority,
  resolveStateDir,
  checkStickyOff,
  checkEnableMarker,
  setStickyOff,
  isCodeSpawnMode,
  validateTurnBody,
  isActiveAdminOwner,
  checkTurnGates,
  createOwnerLoopRoute,
};
