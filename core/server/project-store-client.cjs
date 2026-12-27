'use strict';
const { because, reasonOf, knownCode } = require('./startup-fault.cjs');
// sbstndalton/noevia#1264 (option 2 of the lead's 2026-10-16 decision): Node no longer writes
// projects.json or free-chats.json itself and no longer takes their flock with a blocking
// spawnSync(flock). Each save reads the file and its
// version from the Rust front's internal store (noevia-rs bins/noevia-server src/project_store.rs:
// 127.0.0.1:NOEVIA_PROJECT_STORE_PORT, secret NOEVIA_PROJECT_STORE_TOKEN), merges this process's
// changes into it exactly as before (rust-projects.cjs merge / mergeFreeChats), and asks Rust to
// write the result only if the file is still at that version (compare-and-swap). A 409 hands back
// the current file and the merge runs again, at most MAX_ATTEMPTS times. Rust writes atomically
// under the same lock its own routes take, so it is the single writer of both files.
//
// Everything here is async (fetch with a timeout): nothing blocks the event loop. Permanent: the
// NOEVIA_RUST_PROJECT_STORE switch is retired and not read, and so are NOEVIA_RUST_PROJECTS and the
// supervisor's confirmations (sbstndalton/noevia#1071): the web supervisor always starts a front
// that serves the store and hands both processes its port and a secret made for that start.
// index.cjs refuses to start without them; Node has no other way to save either file.

const MAX_ATTEMPTS = 8;
// sbstndalton/noevia#1071 slice 6 (and #2161's explicit markers): this core deletes chats only
// through the store's chat/delete. noevia deploy/tools/assemble-release.sh pairs it with a front
// whose store carries "noevia-chat-delete-store/1" (and refuses the reverse pairings). Keep the
// quoted literal: the release check reads it from this file.
const CHAT_DELETE_CLIENT_MARKER = 'noevia-chat-delete-client/1';
// Release pairing requires foundation + generation-aware Node enforcement.
const CHAT_MOVE_CLIENT_MARKER = 'noevia-chat-move-client/1';
const TIMEOUT_MS = 10000;
// sbstndalton/noevia#2190 round 5: a ChatGPT session may refresh upstream and a model list may
// fetch the catalogue after a refresh (the broker's 15 s each).
const CHATGPT_WAIT_MS = 45000;
// sbstndalton/noevia#2190 round 6: the provider keys' re-seal walks every account's providers.json
// under its lock, so it may wait for a busy one.
const RESEAL_WAIT_MS = 120000;
// sbstndalton/noevia#2202: an MCP session may refresh at the sign-in service (10 s); a start may
// discover and register (up to five 8 s requests).
const MCP_WAIT_MS = 45000;
const SPECIALIST_PAGE_WAIT_MS = 15000; // one small write on the front's own disk
/** One discovery lists every server together (each listing is bounded at 60 s on the front) and may wait for a place. */
const MCP_DISCOVERY_WAIT_MS = 90000;
const MCP_START_WAIT_MS = 120000;
/** Track R5: one tool call on the front (a sign-in refresh, two 30 s handshake requests and a 60 s call,
 *  possibly twice after a refused token, and the close). */
const MCP_CALL_WAIT_MS = 330000;
/** Track R5: one Drive tool on the front, which gives each call 300 s in all and then answers itself. */
const DRIVE_TOOL_WAIT_MS = 330000;
/** Track R14: one project text write on the front, which may wait 30 s for the project's source lock and then write to storage. */
const TEXT_WRITE_WAIT_MS = 330000;
// Track R5: the front's Offline Wikipedia fetch stops at 10 s; this waits a little longer than that.
const KIWIX_TOOL_WAIT_MS = 30000;
const REPLY_CAP = 2 * 32 * 1024 * 1024 + 64 * 1024;
const TEXT_WRITE_OPTIONS = ['expectName', 'expectContent', 'expectAttachment', 'adoptTo', 'adoptAccount'];
// providers.json (sbstndalton/noevia#2190 round 6) is the account's private provider rows: the Rust
// front's routes are its writer; Node saves only its seal-on-load migration here.
const FILES = new Set(['projects.json', 'free-chats.json', 'providers.json']);
const PRESET_BASELINE_OPS = new Set(['session', 'begin', 'settle', 'invalidate', 'verdict', 'router-text']);

const fs = require('node:fs');
const path = require('node:path');
const MAX_TOKEN_BYTES = 4096;
const VISIBLE_ASCII_TOKEN = /^[\x21-\x7e]{32,512}$/;

function readFdBounded(fd) {
  const chunks = [];
  let total = 0;
  const buf = Buffer.alloc(1024);
  try {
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
      if (total > MAX_TOKEN_BYTES) throw new Error('store token exceeds maximum length');
      chunks.push(Buffer.from(buf.subarray(0, n)));
    }
  } finally {
    try { fs.closeSync(fd); } catch { /* already closed */ }
  }
  return Buffer.concat(chunks).toString('utf8').replace(/[\r\n]+$/, '');
}

/**
 * Reads the per-start project store secret once from NOEVIA_PROJECT_STORE_TOKEN_FD (preferred,
 * closing the descriptor immediately), NOEVIA_PROJECT_STORE_TOKEN_FILE (absolute 0600 regular
 * file, opened with O_NOFOLLOW | O_CLOEXEC), or legacy NOEVIA_PROJECT_STORE_TOKEN, removing all
 * three variables from `env` (#1916, #4174). Returns '' if missing or invalid.
 */
function takeTokenFromEnv(env = process.env) {
  const rawFd = env.NOEVIA_PROJECT_STORE_TOKEN_FD;
  const rawFile = env.NOEVIA_PROJECT_STORE_TOKEN_FILE;
  const rawTok = env.NOEVIA_PROJECT_STORE_TOKEN;
  delete env.NOEVIA_PROJECT_STORE_TOKEN_FD;
  delete env.NOEVIA_PROJECT_STORE_TOKEN_FILE;
  delete env.NOEVIA_PROJECT_STORE_TOKEN;

  if (rawFd !== undefined && rawFd !== '') {
    const s = String(rawFd);
    if (!/^[1-9][0-9]*$/.test(s)) return '';
    const fd = Number(s);
    if (!Number.isSafeInteger(fd) || fd < 3) return '';
    try {
      const tok = readFdBounded(fd);
      return VISIBLE_ASCII_TOKEN.test(tok) ? tok : '';
    } catch {
      return '';
    }
  }
  if (rawFile !== undefined && rawFile !== '') {
    const filePath = String(rawFile);
    if (!filePath || filePath.includes('\0') || !path.isAbsolute(filePath)) return '';
    let fd;
    try {
      const flags = fs.constants.O_RDONLY
        | (fs.constants.O_NOFOLLOW || 0)
        | (fs.constants.O_CLOEXEC || 0);
      fd = fs.openSync(filePath, flags);
      const st = fs.fstatSync(fd);
      if (!st.isFile() || (st.mode & 0o077) !== 0) {
        try { fs.closeSync(fd); } catch { /* ignore */ }
        return '';
      }
      const tok = readFdBounded(fd);
      return VISIBLE_ASCII_TOKEN.test(tok) ? tok : '';
    } catch {
      if (fd !== undefined) {
        try { fs.closeSync(fd); } catch { /* ignore */ }
      }
      return '';
    }
  }
  return String(rawTok || '');
}

/** Whether the environment hands over the Rust store (see the header): its port and secret. */
function enabledFrom(env = process.env, warn = console.warn, tokenOverride) {
  const port = Number(env.NOEVIA_PROJECT_STORE_PORT);
  const tok = tokenOverride !== undefined ? String(tokenOverride || '') : String(env.NOEVIA_PROJECT_STORE_TOKEN || '');
  if (!Number.isInteger(port) || port < 1 || port > 65535 || tok.length < 32) {
    warn('The Rust project store is not configured: NOEVIA_PROJECT_STORE_PORT or NOEVIA_PROJECT_STORE_TOKEN is missing or invalid (the web supervisor sets both).');
    return false;
  }
  return true;
}

function busy() {
  return Object.assign(new Error('The project store is busy. Try again shortly.'), { status: 503, code: 'PROJECTS_BUSY' });
}

/** The store's answer as the error Node's own path would have thrown. */
function failure(status, body) {
  if (status === 503 && body && body.code === 'PROJECTS_BUSY') return busy();
  if (status === 410) return Object.assign(new Error('account no longer exists'), { status: 410 });
  return Object.assign(new Error(`project store answered ${status}${body && body.error ? `: ${String(body.error).slice(0, 200)}` : ''}`), { status: 500, code: 'PROJECT_STORE_FAILED' });
}

function createClient({ port, token, fetchImpl = globalThis.fetch, timeoutMs = TIMEOUT_MS }) {
  /** `abort` (optional): the caller's own signal, e.g. a chat's Stop. The deadline still applies; an
   *  abort throws an AbortError (not "busy"), so a caller can tell a Stop from an outage. The front
   *  finishes work it has begun (a refresh is stored whatever the caller does). */
  async function call(op, payload, wait = timeoutMs, abort = null) {
    let res;
    try {
      res = await fetchImpl(`http://127.0.0.1:${port}/v1/${op}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-noevia-store-token': token },
        body: JSON.stringify(payload),
        signal: abort ? AbortSignal.any([AbortSignal.timeout(wait), abort]) : AbortSignal.timeout(wait),
      });
    } catch (err) {
      if (abort && abort.aborted) throw Object.assign(new Error('The request was stopped.'), { name: 'AbortError', code: 'ABORT_ERR', cause: err });
      // Unreachable or too slow: as a store that could not be locked in time.
      throw Object.assign(busy(), { cause: err });
    }
    let body = null;
    // #920: bounded, like every reply read: the store's text limit (32 MiB), JSON-escaped, plus the envelope.
    try { body = await require('./http.cjs').readCappedJson(res, REPLY_CAP); } catch { /* empty, non-JSON or over the cap */ }
    return { status: res.status, body };
  }
  // Dedicated bounded context exchange over the existing private store capability. Never
  // reuse the project-file 32 MiB reply cap or export the token back into process.env.
  async function featureContext(body, { timeoutMs = 2500 } = {}) {
    // The reason is for the start's log line only (startup-fault.cjs).
    const unavailable = (...why) => because(Object.assign(new Error('Feature runtime context is unavailable.'), { status: 503, code: 'FEATURE_RUNTIME_CONTEXT_UNAVAILABLE' }), ...why);
    if (typeof body !== 'string' || Buffer.byteLength(body, 'utf8') > 32768
      || !Number.isFinite(timeoutMs) || timeoutMs <= 0 || timeoutMs > 2500
      || !Number.isInteger(port) || port < 1 || port > 65535 || typeof token !== 'string' || token.length < 32) throw unavailable('front port or token missing');
    const abort = new AbortController();
    const deadline = require('node:perf_hooks').performance.now() + timeoutMs;
    let timer, reader, timedOut = false;
    const expired = new Promise((_, reject) => { timer = setTimeout(() => {
      timedOut = true; abort.abort(); reader?.cancel().catch(() => {}); reject(unavailable());
    }, timeoutMs); });
    try {
      const fetched = Promise.resolve().then(() => fetchImpl(`http://127.0.0.1:${port}/v1/features/context`, {
        method: 'POST', redirect: 'error', cache: 'no-store',
        headers: { 'content-type': 'application/json', 'x-noevia-store-token': token },
        body, signal: abort.signal,
      })).then(response => {
        if (timedOut) { response?.body?.cancel?.().catch(() => {}); throw unavailable(); }
        return response;
      });
      const response = await Promise.race([fetched, expired]);
      if (!response?.body || typeof response.body.getReader !== 'function') throw unavailable();
      reader = response.body.getReader();
      const chunks = []; let size = 0;
      for (;;) {
        const { done, value } = await Promise.race([reader.read(), expired]);
        if (timedOut || require('node:perf_hooks').performance.now() >= deadline) throw unavailable();
        if (done) break;
        size += value.byteLength;
        if (size > 2048) throw unavailable();
        chunks.push(Buffer.from(value));
      }
      if (response.status !== 200) throw unavailable('status', response.status);
      if (timedOut || require('node:perf_hooks').performance.now() >= deadline || response.headers.get('cache-control') !== 'no-store') throw unavailable();
      return Buffer.concat(chunks, size).toString('utf8');
    } catch (error) {
      if (timedOut) throw unavailable('no answer in time');
      const known = reasonOf(error);
      throw known.length ? unavailable(...known) : unavailable(knownCode(error?.cause?.code) || 'no answer');
    }
    finally {
      clearTimeout(timer); abort.abort();
      if (reader) { reader.cancel().catch(() => {}); reader.releaseLock(); }
    }
  }
  // noevia-rs model_maint/reload.rs: the front's preset reload baseline (preset-reload.cjs
  // createBridgeReloadGuard). { status, body }; throws when the front does not answer in time.
  async function presetBaseline(op, payload, { timeoutMs: wait = 5000 } = {}) {
    if (!PRESET_BASELINE_OPS.has(op)) throw new Error(`not a preset baseline op: ${op}`);
    return call(`preset-baseline/${op}`, payload, wait);
  }
  // Port contract S9 (rust-approval-registry.cjs): the front's approval registry. { status, body };
  // `signal` drops a wait (the turn stopped), which withdraws its question at the front.
  async function approvals(op, payload, { wait = timeoutMs, signal = null } = {}) {
    if (!require('./rust-approval-registry.cjs').OPS.has(op)) throw new Error(`not an approval op: ${op}`);
    return call(`approvals/${op}`, payload, wait, signal);
  }
  // port-15 step C (turn-fence-front.cjs): the front's turn fences. { status, body, capability }; throws when the
  // front does not answer within `wait` (the caller treats every failure as closed). A small reply cap: the answers
  // are a token, an open flag or a revoked flag.
  async function turnFence(op, payload, wait) {
    if (!['start', 'check', 'revoke'].includes(op)) throw new Error(`not a turn fence op: ${op}`);
    const res = await fetchImpl(`http://127.0.0.1:${port}/v1/turn-fence/${op}`, {
      method: 'POST', redirect: 'error', cache: 'no-store',
      headers: { 'content-type': 'application/json', 'x-noevia-store-token': token },
      body: JSON.stringify(payload), signal: AbortSignal.timeout(wait),
    });
    let body = null;
    try { body = await require('./http.cjs').readCappedJson(res, 4096); } catch { body = null; }
    return { status: res.status, body, capability: res.headers?.get?.('x-noevia-capability') ?? null,
      fenceOwner: res.headers?.get?.('x-noevia-fence-owner') ?? null };
  }
  return {
    featureContext,
    turnFence,
    async autoRolesReady() {
      const { status, body } = await call('auto-roles/proof', {});
      if (status !== 200 || body?.capability !== 'rust-auto-roles-write') throw because(new Error('Native auto-roles write pairing is required'), 'proof status', status);
    },
    async clearAutoRoles(user, name) {
      const { status, body } = await call('auto-roles/clear', { user, name }, RESEAL_WAIT_MS);
      if (status !== 200 || !Array.isArray(body?.cleared)) throw failure(status, body);
      return body.cleared;
    },
    /** R3-0: `{ lastLoadedCleared, nodeCleared }`; the front clears its copies of the last-loaded model and the identity cache, then Node's through the bridge. */
    async forgetModelState(name) {
      const { status, body } = await call('model-state/forget', { name });
      if (status !== 200 || !body || typeof body.nodeCleared !== 'boolean') throw failure(status, body);
      return body;
    },
    presetBaseline,
    /** #2516: the front's native auto-tune runner (rust-autotune-runner.cjs): `{ running }` for
     *  `state`, its `flushReload(model)` for `flush`. `{ status, body }`; throws when the front does not
     *  answer in time. */
    async autotune(op, payload, { timeoutMs: wait = 5000 } = {}) {
      if (op !== 'state' && op !== 'flush') throw new Error(`not an auto-tune op: ${op}`);
      return call(`autotune/${op}`, payload, wait);
    },
    approvals,
    async grantContext(user, chat) {
      const { status, body } = await call('chat/grant-context', { user, chat });
      if (status !== 200) throw moveFailure(status, body);
      return require('./chat-grant-context.cjs').validate(chat, body);
    },
    async chatMove(user, chat, projectId, patch = {}) {
      const payload = { user, chat, projectId };
      if (Object.hasOwn(patch, 'frame')) payload.frame = patch.frame;
      const { status, body } = await call('chat/move', payload);
      const grants = require('./chat-grant-context.cjs');
      const from = grants.holder(body?.from), to = grants.holder(body?.to);
      if (status !== 200) throw moveFailure(status, body);
      if (!from || from.kind === 'absent' || !to || to.kind === 'absent' || !grants.decimal(body?.generation) ||
          !grants.sameHolder(to, projectId === null ? { kind: 'free' } : { kind: 'project', id: projectId })) throw failure(500, null);
      return { status: 200, from: from.kind === 'free' ? null : from.id, generation: body.generation };
    },
    /** { version, text } (text null: no file). */
    async read(user, file) {
      if (!FILES.has(file)) throw new Error(`not a store file: ${file}`);
      const { status, body } = await call('read', { user, file });
      if (status !== 200 || !body || typeof body.version !== 'string') throw failure(status, body);
      return { version: body.version, text: typeof body.text === 'string' ? body.text : null };
    },
    /** { ok: true, version } or { conflict: true, version, text }. */
    async write(user, file, version, text) {
      if (!FILES.has(file)) throw new Error(`not a store file: ${file}`);
      const { status, body } = await call('write', { user, file, version, text });
      if (status === 200 && body && typeof body.version === 'string') return { ok: true, version: body.version };
      if (status === 409 && body && typeof body.version === 'string') return { conflict: true, version: body.version, text: typeof body.text === 'string' ? body.text : null };
      throw failure(status, body);
    },
    // sbstndalton/noevia#1071 slice 4: a chat's transcript (history-<id>.json), which the Rust store
    // alone writes (noevia-rs crates/server-projects transcript). Node never writes the file and has
    // no fallback: an unreachable or refusing store is an error here, never a local write.
    /** { history, revision, exists }. */
    async historyRead(user, chat) {
      const { status, body } = await call('history/read', { user, chat });
      if (status === 200 && body && typeof body.revision === 'string') return { history: body.history, revision: body.revision, exists: body.exists === true };
      throw historyFailure(status, body);
    },
    /** Saves `history` (the store keeps the last 5,000 entries, sanitised) if the transcript is at
     *  `baseRevision` (or absent, `ifAbsent`; neither: unconditionally). `supersedePartial`: the
     *  client's own save, which replaces a saved partial reply unless its reply still runs.
     *  { ok: true, revision } | { conflict: true, history, revision, exists, proposedRevision } |
     *  { deleted: true } (the chat is tombstoned: nothing written). `origin`: who asks (originOf). */
    async historyWrite(user, chat, history, { baseRevision, ifAbsent = false, supersedePartial = false, origin } = {}) {
      const payload = { user, chat, history, origin: originOf(origin) };
      if (typeof baseRevision === 'string') payload.baseRevision = baseRevision;
      if (ifAbsent) payload.ifAbsent = true;
      if (supersedePartial) payload.supersedePartial = true;
      const { status, body } = await call('history/write', payload);
      if (status === 200 && body && typeof body.revision === 'string') return { ok: true, revision: body.revision };
      if (status === 409 && body && typeof body.revision === 'string') {
        return { conflict: true, history: body.history, revision: body.revision, exists: body.exists === true, proposedRevision: body.proposedRevision };
      }
      if (status === 410 && body && body.code === 'CHAT_DELETED') return { deleted: true };
      throw historyFailure(status, body);
    },
    /** chat-interrupted-turn.cjs: `entry` after the user message `message` if that is still last, in
     *  one hold of the store's lock. 'saved' | 'not-last' | 'no-user-message' | 'deleted'. */
    async historyAppendIfLast(user, chat, message, entry, { origin } = {}) {
      const { status, body } = await call('history/append-if-last', { user, chat, message, entry, origin: originOf(origin) });
      if (status === 200 && body && HISTORY_OUTCOMES.has(body.outcome)) return body.outcome;
      throw historyFailure(status, body);
    },
    /** Removes the transcript only if it is exactly what saving `history` would have written. */
    async historyRemoveIf(user, chat, history, { origin } = {}) {
      const { status, body } = await call('history/remove-if', { user, chat, history, origin: originOf(origin) });
      if (status === 200 && body && typeof body.removed === 'boolean') return body.removed;
      throw historyFailure(status, body);
    },
    /** sbstndalton/noevia#1071 slice 6: a chat's whole delete, one store operation under the
     *  transcript lock (noevia-rs crates/server-projects chat_delete): the tombstone, the list
     *  without the chat (written by the store), then the transcript, context meter, brain note and
     *  saved partial reply. `kind`: 'free', 'project' (with `projectId`) or 'unlisted' (a deleted
     *  project's chat, which no list holds any more). { deleted, swept, leftovers }: `deleted`
     *  taken out of its list now; `swept` already deleted and in no list, its leftover files
     *  removed; neither: no such chat. A failed list save takes the tombstone back and removes
     *  nothing (failure()); 'unlisted' for a chat a list still holds is { listed: true }. Node
     *  never removes those files itself. */
    async chatDelete(user, chat, { kind, projectId, origin = 'remove' } = {}) {
      const payload = { user, chat, kind, origin: originOf(origin) };
      if (kind === 'project') payload.projectId = projectId;
      const { status, body } = await call('chat/delete', payload);
      if (status === 200 && body && typeof body.deleted === 'boolean') return { deleted: body.deleted, swept: body.swept === true, leftovers: Number(body.leftovers) || 0 };
      if (status === 409 && body && body.code === 'CHAT_LISTED') return { deleted: false, swept: false, leftovers: 0, listed: true };
      throw historyFailure(status, body);
    },
    /** noevia#2977: whether `chat` is deleted for good for `user`, checked by the Rust front under
     *  `chat-transcripts.lock` (`POST /v1/chat/deleted`). Resolves to a boolean; throws 503
     *  PROJECTS_BUSY when the lock stays busy or the front does not answer in time. */
    async chatDeleted(user, chat, { timeoutMs: wait = 2500 } = {}) {
      const { status, body } = await call('chat/deleted', { user, chat }, wait);
      if (status === 200 && body && typeof body.deleted === 'boolean') return body.deleted;
      throw historyFailure(status, body);
    },
    /** sbstndalton/noevia#2190 round 4: the legacy WebDAV storage setup, saved by the Rust front (the
     *  only writer of storage_connections) only while the account has no row or a local one.
     *  { saved }. Throws the store's failure otherwise. */
    async storageLegacyWebdav(user, { baseUrl = '', username = '', secret = '', corpusRoot = '' } = {}) {
      const { status, body } = await call('storage/legacy-webdav', { user, baseUrl: String(baseUrl), username: String(username), secret: String(secret), corpusRoot: String(corpusRoot) });
      if (status === 200 && body && typeof body.saved === 'boolean') return { saved: body.saved };
      throw failure(status, body);
    },
    /** Track R14: the internal project tools' text write (project_create_file, project_append_file,
     *  project_replace_text) as one store op on the front. `options` carries expectName, expectContent,
     *  expectAttachment, adoptTo and adoptAccount; a key is sent only when its value is not undefined
     *  (null stays null). The front answers { file } (the source record as saved) or { error } (a
     *  message written for the model, thrown unchanged); 404 is a removed account. */
    async textWrite(user, project, name, text, options = {}) {
      const body = { user, project, name, text };
      for (const key of TEXT_WRITE_OPTIONS) if (options && options[key] !== undefined) body[key] = options[key];
      // After the request left, only the front's own answer says what happened: a timeout, a reset, a
      // 5xx it did not answer itself or an unreadable 200 may follow a write that landed
      // (`TEXT_WRITE_UNKNOWN`). The front's refusals before any write (400, 401, its 503, an empty 404
      // from a front without the op) are `TEXT_WRITE_NOT_TAKEN`.
      const unknown = () => Object.assign(new Error('the project store did not confirm the write'), { code: 'TEXT_WRITE_UNKNOWN' });
      const notTaken = (status) => Object.assign(new Error(`noevia's project store could not take this write right now (${status}); nothing was saved. Try again shortly.`), { status: 503, code: 'TEXT_WRITE_NOT_TAKEN' });
      let status, reply;
      try { ({ status, body: reply } = await call('projects/text-write', body, TEXT_WRITE_WAIT_MS)); }
      // A refused connection never reached the front: nothing was written.
      catch (err) { if (err && err.cause && err.cause.cause && err.cause.cause.code === 'ECONNREFUSED') throw notTaken(503); throw unknown(); }
      if (status === 200 && reply && reply.file && typeof reply.file === 'object') return reply.file;
      if (status === 200 && reply && typeof reply.error === 'string') throw Object.assign(new Error(reply.error), { code: 'TEXT_WRITE_REFUSED' });
      if (status === 404 && reply && reply.error === 'no such account') throw Object.assign(new Error('account no longer exists'), { status: 410 });
      if ([400, 401, 404, 503].includes(status)) throw notTaken(status);
      throw unknown();
    },
    /** sbstndalton/noevia#2190 round 6: re-seals the provider keys in the files the front alone
     *  writes, in one pass per file under its lock (`scope`: `user`, `shared` or `all`), with the
     *  current and the previous key. { ok: true, tables, failures } (counts per file; a row that
     *  no key opens is a failure, not an error). Throws the store's failure otherwise (503 when
     *  the credential keys cannot be loaded). Used by the secrets rotation (secrets-rotate.cjs). */
    async providersReseal(scope = 'all') {
      const { status, body } = await call('providers/reseal', { scope: String(scope) }, RESEAL_WAIT_MS);
      if (status === 200 && body && body.ok === true) return body;
      throw failure(status, body);
    },
    /** The seal-on-load migration of a plaintext provider key, done by the front (noevia-rs
     *  provider_key_seal_host.rs, cargo feature and capability `rust-provider-key-seal`): one pass
     *  over `user`'s providers.json under the file's lock with the current key. { sealed } (the
     *  keys sealed by this call; 0 when none was left). A front without the op (404) throws code
     *  SEAL_LEGACY_UNAVAILABLE, so the caller can keep its own migration; any other answer throws
     *  the store's failure. The answer never holds a key. */
    async providersSealLegacy(user) {
      const { status, body } = await call('providers/seal-legacy', { user: String(user) }, RESEAL_WAIT_MS);
      if (status === 200 && body && body.ok === true && Number.isSafeInteger(body.sealed) && body.sealed >= 0) return { sealed: body.sealed };
      if (status === 404) throw Object.assign(new Error('the Rust front has no provider key seal'), { code: 'SEAL_LEGACY_UNAVAILABLE' });
      throw failure(status, body);
    },
    /** sbstndalton/noevia#2190 round 5: Sign in with ChatGPT's token broker (the Rust front,
     *  chatgpt_oauth_routes.rs). Each answers { ok: true, ... } or { ok: false, status, error, code }
     *  (the broker's refusal, written for people). A session may refresh and a catalogue read may
     *  fetch upstream (15 s each), so these wait longer than the file operations.
     *  `session` hands out an access token, never a refresh token. */
    async chatgptSession(user, rejected = null) {
      const { status, body } = await call('chatgpt/session', { user, ...(rejected ? { rejected: String(rejected) } : {}) }, CHATGPT_WAIT_MS);
      if (status === 200 && body && typeof body.accessToken === 'string' && typeof body.generation === 'string') {
        return { ok: true, session: { accessToken: body.accessToken, accountId: String(body.accountId ?? ''), fedRamp: body.fedRamp === true,
          expiresAt: Number.isFinite(body.expiresAt) ? body.expiresAt : null, generation: body.generation } };
      }
      return chatgptRefusal(status, body);
    },
    async chatgptReject(user, generation) {
      const { status, body } = await call('chatgpt/reject', { user, generation: String(generation || '') }, CHATGPT_WAIT_MS);
      return status === 200 && body ? { ok: true, marked: body.marked === true } : chatgptRefusal(status, body);
    },
    async chatgptCatalogue(user) {
      const { status, body } = await call('chatgpt/catalogue', { user }, CHATGPT_WAIT_MS);
      return status === 200 && body && Array.isArray(body.models) ? { ok: true, models: body.models } : chatgptRefusal(status, body);
    },
    async chatgptDisconnect(user) {
      const { status, body } = await call('chatgpt/disconnect', { user }, CHATGPT_WAIT_MS);
      return status === 200 && body?.ok === true ? { ok: true } : chatgptRefusal(status, body);
    },
    /** sbstndalton/noevia#2202: the MCP credential broker (the Rust front, mcp_routes.rs). Each answers
     *  { ok: true, ... } or { ok: false, status, error, code? } (the broker's refusal, written for
     *  people). A session may refresh at the sign-in service, a start may discover and register at
     *  it, and a key is only ever handed out for the one call asking.
     *  `mcpSession` hands out an access token, never a refresh token. */
    async mcpSession(user, server, rejected = null, { signal = null } = {}) {
      const { status, body } = await call('mcp/session', { user, server, ...(rejected ? { rejected: String(rejected) } : {}) }, MCP_WAIT_MS, signal);
      if (status === 200 && body && typeof body.accessToken === 'string' && typeof body.generation === 'string') {
        return { ok: true, session: { accessToken: body.accessToken, expiresAt: Number.isFinite(body.expiresAt) ? body.expiresAt : null, generation: body.generation } };
      }
      return mcpRefusal(status, body);
    },
    async mcpKey(user, server, { signal = null } = {}) {
      const { status, body } = await call('mcp/key', { user, server }, MCP_WAIT_MS, signal);
      if (status === 200 && body && body.headers && typeof body.headers === 'object' && !Array.isArray(body.headers)) return { ok: true, headers: body.headers };
      return mcpRefusal(status, body);
    },
    async mcpReject(user, server, generation) {
      const { status, body } = await call('mcp/reject', { user, server, generation: String(generation || '') }, MCP_WAIT_MS);
      return status === 200 && body ? { ok: true, marked: body.marked === true } : mcpRefusal(status, body);
    },
    async mcpStart({ user, server, serverUrl, challenge = '', purpose = 'connect' }) {
      const { status, body } = await call('mcp/start', { user, server, serverUrl, challenge: String(challenge || ''), purpose }, MCP_START_WAIT_MS);
      return status === 200 && body && typeof body.signIn === 'string' ? { ok: true, signIn: body.signIn } : mcpRefusal(status, body);
    },
    async mcpSetClient({ server, serverUrl, clientId, clientSecret = '', challenge = '' }) {
      const { status, body } = await call('mcp/client', { server, serverUrl, clientId: String(clientId ?? ''), clientSecret: String(clientSecret ?? ''), challenge: String(challenge || '') }, MCP_START_WAIT_MS);
      return status === 200 && body?.ok === true ? { ok: true } : mcpRefusal(status, body);
    },
    async mcpClientInfo(server) {
      const { status, body } = await call('mcp/client-info', { server }, MCP_WAIT_MS);
      return status === 200 && body && 'client' in body ? { ok: true, client: body.client } : mcpRefusal(status, body);
    },
    async mcpForgetServer(server) {
      const { status, body } = await call('mcp/forget', { server }, MCP_WAIT_MS);
      return status === 200 && body?.ok === true ? { ok: true } : mcpRefusal(status, body);
    },
    async mcpKeySet(user, server, headers) {
      const { status, body } = await call('mcp/key-set', { user, server, headers }, MCP_WAIT_MS);
      return status === 200 && body?.ok === true ? { ok: true } : mcpRefusal(status, body);
    },
    /** sbstndalton/noevia row T: what the front's MCP discovery knows (mcp_discovery_actor.rs). `force`
     *  rediscovers now; `generation` is the one this process holds, answered `{ unchanged: true }` while
     *  it is current. Throws the store's failure (503 while discovery cannot answer): a caller offers
     *  no tools then, never the last list. */
    /** Track R5: one MCP tool call, run by the front (mcp_call.rs, `POST /v1/mcp/call`): `{ status, body }`,
     *  where 200 is `{ text, reduce }` and 404 means the front runs no calls. `signal` is the chat's Stop. */
    async mcpCall(payload, { signal = null } = {}) {
      return call('mcp/call', payload, MCP_CALL_WAIT_MS, signal);
    },
    async mcpDiscovery({ force = false, generation = null, incarnation = null } = {}) {
      const { status, body } = await call('mcp/discovery', { ...(typeof incarnation === 'string' ? { incarnation } : {}), ...(force ? { force: true } : {}), ...(Number.isSafeInteger(generation) ? { generation } : {}) }, MCP_DISCOVERY_WAIT_MS);
      if (status === 200 && body && (body.unchanged === true || (body.version === 1 && Array.isArray(body.servers) && Array.isArray(body.offers) && Array.isArray(body.boxes)))) return body;
      throw failure(status, body);
    },
    /** sbstndalton/noevia#2446 slice 4b: a coworker conversation's `space_page_save` (specialist-page-save.cjs). The
     *  front resolves the chat and project against `user`'s own coworkers and owns every grant and limit; this only
     *  carries the call and answers `{ status, body }` as it came (it never throws on a refusal). */
    async specialistPageSave(payload) {
      return call('specialists/page-save', payload, SPECIALIST_PAGE_WAIT_MS);
    },
    /** The three credential tables' re-seal for a secrets rotation (rust-mcp-credentials.cjs). */
    async mcpReseal() {
      const { status, body } = await call('mcp/reseal', {}, RESEAL_WAIT_MS);
      if (status === 200 && body && body.ok === true) return body;
      throw failure(status, body);
    },
    /** sbstndalton/noevia#2190 round 7: Google Drive's token broker (the Rust front, gdrive.rs and
     *  connector_routes.rs). `admin` is the authenticated account's role (the backup slot doubles as
     *  an administrator's Drive). Each answers { ok: true, ... } or { ok: false, status, error, code }.
     *  `session` hands out an access token, never a refresh token. */
    async gdriveSession(user, admin, rejected = null) {
      const { status, body } = await call('gdrive/session', { user, admin: admin === true, ...(rejected ? { rejected: String(rejected) } : {}) }, CHATGPT_WAIT_MS);
      if (status === 200 && body && typeof body.accessToken === 'string' && typeof body.generation === 'string') {
        return { ok: true, session: { accessToken: body.accessToken, expiresAt: Number.isFinite(body.expiresAt) ? body.expiresAt : null, generation: body.generation } };
      }
      return chatgptRefusal(status, body);
    },
    async gdriveReject(user, admin, generation) {
      const { status, body } = await call('gdrive/reject', { user, admin: admin === true, generation: String(generation || '') }, CHATGPT_WAIT_MS);
      return status === 200 && body ? { ok: true, dropped: body.dropped === true } : chatgptRefusal(status, body);
    },
    /** Track R5: one chat Drive tool, or an approval card's target, run by the front (gdrive_tools.rs):
     *  `{ status, body }`; 404 means the front runs no Drive tools. */
    async gdriveTool(payload) {
      return call('gdrive/tool', payload, DRIVE_TOOL_WAIT_MS);
    },
    /** Track R5: one Offline Wikipedia tool run by the front (kiwix_tools.rs): `{ status, body }`; 404 means the
     *  front runs none. */
    async kiwixTool(payload) {
      return call('kiwix/tool', payload, KIWIX_TOOL_WAIT_MS);
    },
    async gdriveTarget(payload) {
      return call('gdrive/target', payload, DRIVE_TOOL_WAIT_MS);
    },
    async gdriveDisconnect(user, admin) {
      const { status, body } = await call('gdrive/disconnect', { user, admin: admin === true }, CHATGPT_WAIT_MS);
      return status === 200 && body?.ok === true ? { ok: true } : chatgptRefusal(status, body);
    },
    /** Track R12 (NOEVIA_RUST_USAGE_WRITES=1, usage.cjs useFront): one usage record for `user`, made by the
     *  front, the file's only writer then. `{ kind: 'reply', model, usage }` or `{ kind: 'tool', name }`.
     *  Resolves to what the front did ('written', 'nothing', 'skipped'), or 'unsupported' for a front without the op;
     *  throws when it could not be asked. */
    async usageRecord(user, record) {
      const { status, body } = await call('usage/record', { user, ...record });
      if (status === 200 && body && body.ok === true) return body.recorded;
      // A front without the op (older than this core): the caller writes the record itself.
      if (status === 404) return 'unsupported';
      throw failure(status, body);
    },
    /** secrets:rotate (round 7 review): the front re-seals every account's token file under the current
     *  secrets.key, under its own fence. { ok: true, counts: { current, rotated, empty, failed } } or a refusal
     *  (a 404 is an older front without the op). Counts only: no name, id or token. */
    async gdriveReseal() {
      const { status, body } = await call('gdrive/reseal', {}, CHATGPT_WAIT_MS);
      const n = (k) => (Number.isInteger(body?.[k]) && body[k] >= 0 ? body[k] : null);
      if (status === 200 && body && ['current', 'rotated', 'empty', 'failed'].every((k) => n(k) !== null)) {
        return { ok: true, counts: { current: body.current, rotated: body.rotated, empty: body.empty, failed: body.failed } };
      }
      return chatgptRefusal(status, body);
    },
    /** `rust-chat-mirror-v1`: the account's Diary mirror should look again (a project change, an import):
     *  at `chatId`, or at everything when null. The front's schedule decides when it runs (rust-chat-mirror.cjs). */
    async chatMirrorSchedule(user, chatId = null, immediate = false) {
      const { status } = await call('chat-mirror/schedule', { user, chatId, immediate: immediate === true });
      if (status !== 200) throw Object.assign(new Error('the chat mirror schedule did not take the request'), { status });
    },
    /** A request from `user` started: the front reads their change journal now. */
    async chatMirrorTouch(user) {
      const { status } = await call('chat-mirror/touch', { user });
      if (status !== 200) throw Object.assign(new Error('the chat mirror schedule did not take the request'), { status });
    },
  };
}

/** A broker refusal ({ error, code, status }) or an unusable answer, as { ok: false, ... }. */
function chatgptRefusal(status, body) {
  // Only the broker's own refusals carry their status; anything else (the store's 401 for a wrong
  // secret, a 404 from an older front, a 5xx) is "try again", never its raw text.
  if (!body || !Number.isInteger(body.status) || typeof body.error !== 'string') return { ok: false, status: 503 };
  return { ok: false, status: body.status, error: body.error, code: typeof body.code === 'string' ? body.code : undefined };
}

/** The MCP broker's refusal ({ error, code?, status, needsClient?, issuer? }), or an unusable answer. */
function mcpRefusal(status, body) {
  const refusal = chatgptRefusal(status, body);
  if (refusal.ok === false && refusal.error !== undefined && body.needsClient === true) return { ...refusal, needsClient: true, issuer: typeof body.issuer === 'string' ? body.issuer : undefined };
  return refusal;
}

function moveFailure(status, body) {
  if ([400, 404, 409].includes(status)) return Object.assign(new Error(body?.error || 'The chat or destination is unavailable.'), { status, ...(typeof body?.code === 'string' ? { code: body.code } : {}) });
  return failure(status, body);
}

const HISTORY_OUTCOMES = new Set(['saved', 'not-last', 'no-user-message', 'deleted']);

/** sbstndalton/noevia#2153: who asks for a transcript change, journalled on its entry by the Rust
 *  store (journal.rs Origin), which refuses any other value. The chat change journal builds a
 *  chat's brain only for `history` (the user's own save, the history POST); `import` and `remove`
 *  are the conversation import publishing and taking back, `turn` an interrupted reply's append.
 *  Anything unnamed is sent as `other`. An older store ignores the field (mirror-only entries). */
const HISTORY_ORIGINS = new Set(['history', 'import', 'turn', 'remove', 'other']);
const originOf = (origin) => (HISTORY_ORIGINS.has(origin) ? origin : 'other');

/** A transcript op's refusal: a bad request stays a 400 (the caller's input), the rest as failure(). */
function historyFailure(status, body) {
  if (status === 400) return Object.assign(new Error(body && body.error ? String(body.error).slice(0, 200) : 'bad request'), { status: 400 });
  return failure(status, body);
}

/** One account's transcripts through `client`, the user bound here (the request's own workspace
 *  makes it, workspace.cjs), so no caller names another account's. */
function transcriptsFor(client, user) {
  return {
    read: (chat) => client.historyRead(user, chat),
    write: (chat, history, options) => client.historyWrite(user, chat, history, options),
    appendIfLast: (chat, message, entry, options) => client.historyAppendIfLast(user, chat, message, entry, options),
    removeIf: (chat, history, options) => client.historyRemoveIf(user, chat, history, options),
    // sbstndalton/noevia#1071 slice 6: the chat's whole delete (project-store-client chatDelete).
    deleteChat: (chat, options) => client.chatDelete(user, chat, options),
    // noevia#2977: locked deleted-state check on the Rust front (project-store-client chatDeleted).
    ...(typeof client?.chatDeleted === 'function'
      ? { isDeleted: (chat, options) => client.chatDeleted(user, chat, options) }
      : {}),
  };
}

/** The client from the supervisor's environment (enabledFrom held), and the secret taken out of
 *  `env` at once (#1916), so no child process, error report or env dump can carry it on. */
function clientFromEnv(env = process.env, options = {}) {
  const { token: providedToken, ...rest } = options;
  const token = providedToken !== undefined ? String(providedToken || '') : takeTokenFromEnv(env);
  delete env.NOEVIA_PROJECT_STORE_TOKEN;
  delete env.NOEVIA_PROJECT_STORE_TOKEN_FD;
  delete env.NOEVIA_PROJECT_STORE_TOKEN_FILE;
  return createClient({ port: Number(env.NOEVIA_PROJECT_STORE_PORT), token, ...rest });
}

/** One workspace's saves, run one at a time in the order they were asked for (a chat's move saves
 *  the free list before the project, #1410), each file's not-yet-started save shared by the
 *  callers that ask again meanwhile (it saves the latest state). `pending()`: a promise for every
 *  save asked so far, or null when idle. */
function createQueue() {
  let tail = Promise.resolve();
  let inFlight = 0;
  const waiting = new Map();
  return {
    run(key, task) {
      if (waiting.has(key)) return waiting.get(key);
      inFlight += 1;
      // Counted down before the save's own promise settles, so a caller that awaited it never
      // sees it still in flight (a request-start refresh would be skipped).
      const p = tail.then(async () => { waiting.delete(key); try { return await task(); } finally { inFlight -= 1; } });
      waiting.set(key, p);
      tail = p.catch(() => {});
      return p;
    },
    pending() { return inFlight > 0 ? tail : null; },
  };
}

/** The answer a save failure gave on the synchronous path (http.cjs saveFailureReply): 503
 *  PROJECTS_BUSY with Retry-After: 1, 410 account no longer exists, anything else 500. */
function failureReply(err) {
  const status = Number.isInteger(err?.status) && err.status >= 401 && err.status <= 599 ? err.status : 500;
  if (status === 500) return { status, headers: {}, body: { error: 'Internal error' } };
  const body = { error: String(err.message || 'Request failed') };
  if (err.code) body.code = err.code;
  return { status, headers: status === 503 ? { 'Retry-After': '1' } : {}, body };
}

/** #1264: a response is held until the store saves its request caused (`saves`, filled by
 *  workspace.cjs onStoreSave) are written, so the next request reads its writes, and a save that
 *  fails replaces the answer with the error the synchronous path gave. Only a buffered answer
 *  (writeHead, then end) is held; one that streams (write()) is sent as it goes, and its saves'
 *  failures are logged, as for a background writer. */
function holdForStoreSaves(res, saves) {
  const writeHead = res.writeHead, write = res.write, end = res.end;
  let head = null, streaming = false, ended = false;
  const flushHead = () => { if (head) { const h = head; head = null; writeHead.apply(res, h); } };
  res.writeHead = function heldWriteHead(...args) {
    if (ended) return this;
    if (streaming) return writeHead.apply(this, args);
    head = args;
    return this;
  };
  res.write = function heldWrite(...args) { streaming = true; flushHead(); return write.apply(this, args); };
  res.end = function heldEnd(...args) {
    if (ended) return this;
    ended = true;
    if (streaming || saves.length === 0) { flushHead(); return end.apply(this, args); }
    Promise.all(saves).then(() => { flushHead(); end.apply(res, args); }, (err) => {
      head = null;
      const f = failureReply(err);
      // The security headers set before the route stay; what described the held body goes.
      for (const name of ['content-length', 'content-disposition', 'content-encoding', 'etag', 'location', 'set-cookie']) if (res.hasHeader?.(name)) res.removeHeader(name);
      writeHead.call(res, f.status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store', ...f.headers });
      end.call(res, JSON.stringify(f.body));
    });
    return this;
  };
}

module.exports = { CHAT_MOVE_CLIENT_MARKER, CHAT_DELETE_CLIENT_MARKER, HISTORY_ORIGINS, takeTokenFromEnv, enabledFrom, createClient, clientFromEnv, createQueue, busy, failureReply, holdForStoreSaves, transcriptsFor, MAX_ATTEMPTS, TIMEOUT_MS };
