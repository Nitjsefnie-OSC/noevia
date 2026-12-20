'use strict';
// Local owner-account loop — Slice 1 skeleton (Spec v2.1, default-off).
//
// Dedicated front-only entry: POST /internal/owner-loop/turn.
// - Never mounted inside rust-chat-turn.cjs createTurnBridge.accept.
// - First check in the handler is verifyLoopCapability (Phase 1 pre-body: loopback peer, no
//   client-ip/xff headers, exact request-target without query string, explicit Host arrival port,
//   single x-noevia-owner-loop-cap header, <= 30 s window, Ed25519 signature against the per-start
//   public verifying key read once from NOEVIA_OWNER_LOOP_VERIFY_KEY_FD, and single-use jti).
//   Core never holds a long-lived signing secret (#4199 Option c C1).
// - Independently enforces NOEVIA_OWNER_LOOP=1, strict request schema, sticky off-flag (O_NOFOLLOW,
//   any non-ENOENT = off), positive enable marker (outside UI_DATA_DIR / backups, O_NOFOLLOW;
//   mode 0600 is hygiene only — same-UID processes in the container are not separated by file modes),
//   Code not in spawn mode, and NOEVIA_OWNER_LOOP_USER active admin (live DB check, no fallback).
// - Slice 1 makes NO model calls and accesses NO Diary data: returns 501 { ok: false, reason: 'not-implemented' }
//   once all gates pass.

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { performance } = require('node:perf_hooks');
const { LOOPBACK, loopbackAuthority } = require('./trusted-front.cjs');

const PATH = '/internal/owner-loop/turn';
const CAP_HEADER = 'x-noevia-owner-loop-cap';
const CAP_DOMAIN = 'noevia-owner-loop-cap-v1';
const HEADER_PREFIX = 'x-noevia-owner-loop';
const MAX_BODY_BYTES = 16 * 1024;
const MAX_PROMPT_BYTES = 8 * 1024;
const CAP_MAX_HEADER_LEN = 512;
const CAP_MAX_TTL_MS = 30_000;
const CAP_FUTURE_SKEW_MS = 2_000;
const CAP_MONO_GRACE_MS = 2_000;
const MAX_SEEN_JTI = 1024;
const BODY_TIMEOUT_MS = 5_000;

const VERIFY_KEY_HEX_RE = /^[0-9a-f]{64}$/;
const START_ID_RE = /^[0-9a-f]{32}$/;
const CAP_RE = /^v1\.([0-9]{13,15})\.([0-9]{13,15})\.([0-9a-f]{32})\.([0-9a-f]{64})\.([0-9a-f]{128})$/;
const RUN_ID_RE = /^[A-Za-z0-9-]{1,64}$/;
const MODEL_ID_RE = /^[\x21-\x7e]{1,256}$/;

// RFC 8410 Ed25519 SubjectPublicKeyInfo DER prefix (12 bytes) + 32-byte raw public key.
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');

// All 8 canonical compressed encodings of Edwards25519's EIGHT_TORSION subgroup (mirrors
// ed25519_dalek::VerifyingKey::is_weak()), plus non-canonical sign-bit-set x=0 encodings
// (0100..80 and ecff..ff).
const WEAK_OR_NONCANONICAL_ED25519_POINTS = new Set([
  '0000000000000000000000000000000000000000000000000000000000000000',
  '0000000000000000000000000000000000000000000000000000000000000080',
  '0100000000000000000000000000000000000000000000000000000000000000',
  '0100000000000000000000000000000000000000000000000000000000000080',
  '26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05',
  '26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85',
  'c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a',
  'c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa',
  'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
  'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff',
]);

const FORBIDDEN_CORE_KEY_ENVS = Object.freeze([
  'NOEVIA_OWNER_LOOP_VERIFY_KEY',
  'NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY_FD',
  'NOEVIA_OWNER_LOOP_SECRET',
  'NOEVIA_OWNER_LOOP_SECRET_FILE',
  'NOEVIA_OWNER_LOOP_SECRET_FD',
]);

const SIBLING_FD_ENVS = Object.freeze([
  'NOEVIA_OWNER_LOOP_VERIFY_KEY_FD',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY_FD',
  'NOEVIA_OWNER_LOOP_SECRET_FD',
]);

const ALL_KEY_ENVS = Object.freeze([
  'NOEVIA_OWNER_LOOP_VERIFY_KEY_FD',
  'NOEVIA_OWNER_LOOP_VERIFY_KEY',
  'NOEVIA_OWNER_LOOP_VERIFY_KEY_FILE',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY_FD',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY',
  'NOEVIA_OWNER_LOOP_SIGNING_KEY_FILE',
  'NOEVIA_OWNER_LOOP_SECRET_FD',
  'NOEVIA_OWNER_LOOP_SECRET',
  'NOEVIA_OWNER_LOOP_SECRET_FILE',
]);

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

function isWeakOrNonCanonicalEd25519Pubkey(raw32) {
  if (!Buffer.isBuffer(raw32) || raw32.length !== 32) return true;
  const hex = raw32.toString('hex');
  if (WEAK_OR_NONCANONICAL_ED25519_POINTS.has(hex)) return true;
  // Reject non-canonical y >= p where p = 2^255 - 19 (little-endian: ed ff ... ff 7f).
  const top = raw32[31] & 0x7f;
  if (top === 0x7f) {
    let allFf = true;
    for (let i = 1; i < 31; i += 1) {
      if (raw32[i] !== 0xff) {
        allFf = false;
        break;
      }
    }
    if (allFf && raw32[0] >= 0xed) return true;
  }
  return false;
}

function isValidVerifyKeyObject(keyObj) {
  return !!(keyObj
    && typeof keyObj === 'object'
    && keyObj.type === 'public'
    && keyObj.asymmetricKeyType === 'ed25519');
}

function parseFdNumber(raw) {
  if (raw === undefined || raw === '') return null;
  const str = String(raw);
  if (!/^[1-9][0-9]*$/.test(str)) return null;
  const num = Number(str);
  return Number.isSafeInteger(num) && num >= 3 ? num : null;
}

function closeFdsDedup(fds) {
  const seen = new Set();
  for (const fd of fds) {
    if (fd !== null && !seen.has(fd)) {
      seen.add(fd);
      try { fs.closeSync(fd); } catch { /* already closed */ }
    }
  }
}

function readExactHex64FromPipe(fd) {
  const buf = Buffer.alloc(65);
  let total = 0;
  try {
    // Spec v2.5 C5: verify-key FD MUST be a pipe (fstat S_ISFIFO).
    // Refuse regular files, sockets, ttys, and any other descriptor type.
    const st = fs.fstatSync(fd);
    if (!st.isFIFO()) {
      const err = new Error('verify key fd must be a pipe (S_ISFIFO)');
      err.code = 'ENOTFIFO';
      throw err;
    }
    while (total < buf.length) {
      let n = 0;
      try {
        n = fs.readSync(fd, buf, total, buf.length - total, null);
      } catch (err) {
        if (err && (err.code === 'EINTR' || err.code === 'EAGAIN')) continue;
        throw err;
      }
      if (n === 0) break;
      total += n;
    }
    if (total !== 64) {
      throw new Error('verify key must be exact 64 lowercase hex bytes');
    }
    return buf.subarray(0, 64).toString('ascii');
  } finally {
    buf.fill(0);
    try { fs.closeSync(fd); } catch { /* already closed */ }
  }
}

function parseVerifyKeyHex(hex) {
  if (typeof hex !== 'string' || !VERIFY_KEY_HEX_RE.test(hex)) return null;
  const raw32 = Buffer.from(hex, 'hex');
  if (isWeakOrNonCanonicalEd25519Pubkey(raw32)) return null;
  try {
    const spki = Buffer.concat([ED25519_SPKI_PREFIX, raw32]);
    const keyObj = crypto.createPublicKey({ key: spki, format: 'der', type: 'spki' });
    return isValidVerifyKeyObject(keyObj) ? keyObj : null;
  } catch {
    return null;
  }
}

/**
 * Reads the per-start Ed25519 public verifying key ONCE from NOEVIA_OWNER_LOOP_VERIFY_KEY_FD
 * (inherited kernel pipe, S_ISFIFO), rejects weak/non-canonical points, wraps it in RFC 8410 SPKI
 * DER via crypto.createPublicKey, closes all sibling *_FD descriptors unconditionally on refusal,
 * and deletes all NOEVIA_OWNER_LOOP_{VERIFY_KEY,SIGNING_KEY,SECRET}* keys from `env`.
 * Core never holds any signing secret (#4199 Option c C1).
 */
function takeLoopVerifyKeyFromEnv(env = process.env, logLine = (line) => { try { fs.writeSync(2, `${line}\n`); } catch { /* ignore */ } }) {
  const hasForbiddenEnv = FORBIDDEN_CORE_KEY_ENVS.some((k) => Object.prototype.hasOwnProperty.call(env, k));
  const rawVerifyFd = env.NOEVIA_OWNER_LOOP_VERIFY_KEY_FD;
  const siblingFds = SIBLING_FD_ENVS.map((k) => parseFdNumber(env[k]));
  for (const k of ALL_KEY_ENVS) {
    delete env[k];
  }

  const fd = parseFdNumber(rawVerifyFd);
  const fdUnparsable = fd === null && rawVerifyFd !== undefined && rawVerifyFd !== '';

  if (hasForbiddenEnv) {
    closeFdsDedup(siblingFds);
    try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
    return null;
  }
  if (fd === null) {
    if (fdUnparsable) {
      closeFdsDedup(siblingFds);
      try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
    }
    return null;
  }
  try {
    const hex = readExactHex64FromPipe(fd);
    const keyObj = parseVerifyKeyHex(hex);
    if (keyObj) return keyObj;
  } catch {
    // fall through to closed refusal below
  }
  closeFdsDedup(siblingFds);
  try { logLine('owner_loop.refused reason=secret'); } catch { /* ignore */ }
  return null;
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

function hasDuplicateRawHeader(req, targetLower) {
  const raw = req && req.rawHeaders;
  if (!Array.isArray(raw)) return false;
  let count = 0;
  for (let i = 0; i < raw.length; i += 2) {
    if (typeof raw[i] === 'string' && raw[i].toLowerCase() === targetLower) {
      count += 1;
      if (count > 1) return true;
    }
  }
  return false;
}

function canonicalCapabilityPayload(startId, iatStr, expStr, jtiHex, bodySha256Hex) {
  return Buffer.from(
    [
      CAP_DOMAIN,
      startId,
      'POST',
      PATH,
      iatStr,
      expStr,
      jtiHex,
      bodySha256Hex,
    ].join('\n'),
    'utf8',
  );
}

/**
 * Phase 1 pre-body capability verification (Spec §1.2 item 2, Option c C1 §3.3 steps 1-7).
 * Unauthenticated failures (steps 1-6) return `{ ok: false, status: 404 }` with zero replay-table
 * writes. Valid-signature replay or replay-table capacity overflow (step 7) returns
 * `{ ok: false, status: 403, reason: 'secret', autoOff: true }`.
 */
function verifyLoopCapability(req, { verifyKey, startId, seenJti, nowMs = Date.now(), monoMs = performance.now() } = {}) {
  // Step 1: verifyKey loaded from pipe and NOEVIA_START_ID is 32 lowercase hex chars.
  if (!isValidVerifyKeyObject(verifyKey) || typeof startId !== 'string' || !START_ID_RE.test(startId)) {
    return { ok: false, status: 404 };
  }
  // Step 2: POST only.
  if (!req || req.method !== 'POST') {
    return { ok: false, status: 404 };
  }
  // Step 3: loopback peer, no proxy headers, explicit arrival port, loopback Host.
  const headers = req.headers || {};
  if (
    !LOOPBACK.test(req.socket?.remoteAddress || '')
    || headers['x-noevia-client-ip']
    || headers['x-forwarded-for']
    || !hasExplicitArrivalPort(headers.host, req.socket?.localPort)
    || !loopbackAuthority(headers.host, req.socket?.localPort)
  ) {
    return { ok: false, status: 404 };
  }
  // Step 4: single well-formed capability header (reject arrays AND duplicate raw headers).
  const rawCap = headers[CAP_HEADER];
  if (
    typeof rawCap !== 'string'
    || rawCap.length > CAP_MAX_HEADER_LEN
    || hasDuplicateRawHeader(req, CAP_HEADER)
  ) {
    return { ok: false, status: 404 };
  }
  const m = CAP_RE.exec(rawCap);
  if (!m) {
    return { ok: false, status: 404 };
  }
  const [, iatStr, expStr, jtiHex, bodySha256Hex, sigHex] = m;
  // Step 5: strict time-window bounds (<= 30 s, 2 s future-iat skew tolerance).
  const iatMs = Number(iatStr);
  const expMs = Number(expStr);
  if (
    !Number.isSafeInteger(iatMs)
    || !Number.isSafeInteger(expMs)
    || expMs <= iatMs
    || expMs - iatMs > CAP_MAX_TTL_MS
    || nowMs < iatMs - CAP_FUTURE_SKEW_MS
    || nowMs > expMs
  ) {
    return { ok: false, status: 404 };
  }
  // Step 6: Ed25519 signature over canonical 8-line payload (strictly before touching seenJti).
  const canonicalBytes = canonicalCapabilityPayload(startId, iatStr, expStr, jtiHex, bodySha256Hex);
  let validSig = false;
  try {
    validSig = crypto.verify(null, canonicalBytes, verifyKey, Buffer.from(sigHex, 'hex')) === true;
  } catch {
    validSig = false;
  }
  if (!validSig) {
    return { ok: false, status: 404 };
  }
  // Step 7: bounded single-use jti replay table with dual wall+monotonic expiry.
  if (seenJti instanceof Map) {
    for (const [key, entry] of seenJti) {
      if (nowMs > entry.wallExpMs && monoMs > entry.monoExpMs) {
        seenJti.delete(key);
      }
    }
    if (seenJti.has(jtiHex)) {
      return { ok: false, status: 403, reason: REASON_CODES.SECRET, autoOff: true };
    }
    if (seenJti.size >= MAX_SEEN_JTI) {
      return { ok: false, status: 403, reason: REASON_CODES.SECRET, autoOff: true };
    }
    seenJti.set(jtiHex, {
      wallExpMs: expMs,
      monoExpMs: monoMs + Math.max(0, expMs - nowMs) + CAP_MONO_GRACE_MS,
    });
  }
  return { ok: true, jtiHex, bodySha256Hex, iatMs, expMs };
}

function verifyBodyDigest(rawBodyBuf, bodySha256Hex) {
  if (!Buffer.isBuffer(rawBodyBuf) || typeof bodySha256Hex !== 'string' || !VERIFY_KEY_HEX_RE.test(bodySha256Hex)) {
    return false;
  }
  const actual = crypto.createHash('sha256').update(rawBodyBuf).digest();
  const expected = Buffer.from(bodySha256Hex, 'hex');
  return actual.length === expected.length && crypto.timingSafeEqual(actual, expected);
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
function checkTurnGates({ env = process.env, dataDir = '', authService, verifyKey, autoSetOff = true }) {
  if (String(env.NOEVIA_OWNER_LOOP || '') !== '1') {
    return { ok: false, status: 403, reason: REASON_CODES.DISABLED };
  }
  const stateDir = resolveStateDir(env, dataDir);
  if (!isValidVerifyKeyObject(verifyKey)) {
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

function readCappedRawBody(req, cap = MAX_BODY_BYTES, timeoutMs = BODY_TIMEOUT_MS) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    let settled = false;
    let timer = null;
    const clear = () => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
    };
    const cleanupListeners = () => {
      if (typeof req.removeListener === 'function') {
        req.removeListener('data', onData);
        req.removeListener('end', onEnd);
        req.removeListener('error', onError);
        req.removeListener('aborted', onAborted);
        req.removeListener('close', onClose);
      }
    };
    const fail = (err, destroyStream = false) => {
      if (settled) return;
      settled = true;
      clear();
      cleanupListeners();
      if (destroyStream && typeof req.destroy === 'function') {
        try { req.destroy(); } catch { /* ignore */ }
      }
      reject(err);
    };
    const onData = (chunk) => {
      if (settled) return;
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      total += buf.length;
      if (total > cap) {
        if (typeof req.pause === 'function') req.pause();
        fail(Object.assign(new Error('body too large'), { code: 'TOO_LARGE' }), false);
        return;
      }
      chunks.push(buf);
    };
    const onEnd = () => {
      if (settled) return;
      settled = true;
      clear();
      cleanupListeners();
      resolve(Buffer.concat(chunks));
    };
    const onError = (err) => fail(err);
    const onAborted = () => fail(Object.assign(new Error('request aborted'), { code: 'ABORTED' }));
    const onClose = () => {
      if (!settled) {
        fail(Object.assign(new Error('request closed early'), { code: 'CLOSED' }));
      }
    };
    timer = setTimeout(() => {
      fail(Object.assign(new Error('body timeout'), { code: 'TIMEOUT' }), true);
    }, timeoutMs);
    if (timer && typeof timer.unref === 'function') timer.unref();
    req.on('data', onData);
    req.on('end', onEnd);
    req.on('error', onError);
    req.on('aborted', onAborted);
    req.on('close', onClose);
  });
}

/**
 * Creates the POST /internal/owner-loop/turn handler registered in index.cjs handleRequestInner.
 * Returns `true` when it handled the request, `false` for any other path.
 */
function createOwnerLoopRoute({
  verifyKey,
  startId,
  env = process.env,
  dataDir = '',
  authService,
  json = defaultJson,
  log = () => {},
  seenJti = new Map(),
  now = () => Date.now(),
  mono = () => performance.now(),
  bodyTimeoutMs = BODY_TIMEOUT_MS,
}) {
  return async function handleOwnerLoop(req, res) {
    const rawUrl = String(req.url || '');
    const [pathname] = rawUrl.split('?');
    if (pathname !== PATH) return false;
    // Bind exact request-target (reject any ?query string with 404 before body read or seenJti).
    if (rawUrl !== PATH) {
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
      // Phase 1 (steps 1-7): pre-body capability verification & single-use jti check.
      const effectiveStartId = startId !== undefined ? startId : env.NOEVIA_START_ID;
      const cap = verifyLoopCapability(req, {
        verifyKey,
        startId: effectiveStartId,
        seenJti,
        nowMs: now(),
        monoMs: mono(),
      });
      if (!cap.ok) {
        if (cap.autoOff) {
          const stateDir = resolveStateDir(env, dataDir);
          if (stateDir) setStickyOff(stateDir, cap.reason);
          return refuse(cap.status, cap.reason);
        }
        json(res, 404, { error: 'Not found' });
        return true;
      }

      // Phase 2 step 8: Core switch check before touching body/filesystem.
      if (String(env.NOEVIA_OWNER_LOOP || '') !== '1') {
        return refuse(403, REASON_CODES.DISABLED);
      }

      // Phase 2 step 9: bounded raw body read (16 KiB, 5 s timeout).
      let rawBodyBuf;
      try {
        rawBodyBuf = await readCappedRawBody(req, MAX_BODY_BYTES, bodyTimeoutMs);
      } catch (err) {
        const shouldClose = err && (err.code === 'TOO_LARGE' || err.code === 'TIMEOUT');
        if (shouldClose && typeof res.setHeader === 'function') {
          res.setHeader('Connection', 'close');
        }
        if (err && err.code === 'TOO_LARGE' && typeof res.once === 'function' && typeof req.destroy === 'function') {
          res.once('finish', () => { try { req.destroy(); } catch { /* ignore */ } });
        }
        return refuse(400, REASON_CODES.BAD_REQUEST);
      }

      // Phase 2 step 10: constant-time body digest check BEFORE JSON.parse.
      if (!verifyBodyDigest(rawBodyBuf, cap.bodySha256Hex)) {
        const stateDir = resolveStateDir(env, dataDir);
        if (stateDir) setStickyOff(stateDir, REASON_CODES.SECRET);
        return refuse(403, REASON_CODES.SECRET);
      }

      // Phase 2 step 11: strict schema check (unknown key = 400 bad-request).
      let parsedJson;
      try {
        parsedJson = JSON.parse(rawBodyBuf.toString('utf8'));
      } catch {
        return refuse(400, REASON_CODES.BAD_REQUEST);
      }
      const parsed = validateTurnBody(parsedJson);
      if (!parsed.ok) {
        return refuse(400, parsed.reason);
      }

      // Phase 2 step 12: Independent Core gates: sticky off-flag, enable marker, untrusted-process, active admin.
      const gate = checkTurnGates({ env, dataDir, authService, verifyKey, autoSetOff: true });
      if (!gate.ok) {
        return refuse(gate.status, gate.reason);
      }

      // Phase 2 step 13: Slice 1 skeleton: no model calls or tool execution yet.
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
  CAP_HEADER,
  CAP_DOMAIN,
  HEADER_PREFIX,
  MAX_BODY_BYTES,
  MAX_PROMPT_BYTES,
  MAX_SEEN_JTI,
  CAP_MAX_TTL_MS,
  REASON_CODES,
  REASON_CODE_SET,
  AUTO_OFF_REASONS,
  ALLOWED_BODY_KEYS,
  isWeakOrNonCanonicalEd25519Pubkey,
  parseVerifyKeyHex,
  takeLoopVerifyKeyFromEnv,
  stripOwnerLoopHeaders,
  canonicalCapabilityPayload,
  verifyLoopCapability,
  verifyBodyDigest,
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
