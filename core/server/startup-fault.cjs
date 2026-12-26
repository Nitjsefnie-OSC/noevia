'use strict';
// noevia#2275: why a start failed, for the log. Only fixed words and codes, each from a list here: the step, the codes and
// class names of the chain of causes, an HTTP status, a reason our own code gave with because(), and the place in our own
// code. Never a message, a name or any other text an error brings along.
const fs = require('node:fs');
const path = require('node:path');

const CODES = new Set([
  ...Object.keys(require('node:os').constants.errno), 'ENOTFOUND', 'EAI_AGAIN',
  'ABORT_ERR', 'MODULE_NOT_FOUND', 'ERR_MODULE_NOT_FOUND', 'ERR_REQUIRE_ESM', 'ERR_DLOPEN_FAILED', 'ERR_INVALID_ARG_TYPE', 'ERR_INVALID_ARG_VALUE',
  'ERR_OUT_OF_RANGE', 'ERR_INVALID_URL', 'ERR_SOCKET_BAD_PORT', 'ERR_SERVER_ALREADY_LISTEN', 'ERR_ASSERTION',
  'UND_ERR_CONNECT_TIMEOUT', 'UND_ERR_HEADERS_TIMEOUT', 'UND_ERR_BODY_TIMEOUT', 'UND_ERR_SOCKET',
  ...['BUSY', 'LOCKED', 'CORRUPT', 'CANTOPEN', 'FULL', 'IOERR', 'READONLY', 'NOTADB', 'PERM', 'CONSTRAINT', 'ERROR', 'SCHEMA', 'NOMEM'].map((c) => `SQLITE_${c}`),
  'FEATURE_RUNTIME_CONTEXT_UNAVAILABLE', 'PROJECTS_BUSY',
]);
const CLASSES = new Set(['Error', 'TypeError', 'RangeError', 'SyntaxError', 'ReferenceError', 'AggregateError', 'DOMException', 'SqliteError', 'AssertionError']);
const WORDS = new Set([
  'hello', 'register', 'renew', 'release',
  'no answer', 'no answer in time', 'reply not accepted', 'status', 'proof status', 'front port or token missing',
  'front restarted', 'settings not readable', 'no session left',
]);
const MAX_CAUSES = 4;

const reasons = new WeakMap();
const isStatus = (n) => Number.isInteger(n) && n >= 100 && n <= 599;
/** Gives an error of our own its reason: words and codes of the lists above, and status numbers; anything else is left out. */
function because(err, ...parts) {
  const known = parts.filter((p) => WORDS.has(p) || CODES.has(p) || isStatus(p));
  if (known.length) reasons.set(err, known);
  return err;
}
const reasonOf = (err) => (err !== null && typeof err === 'object' && reasons.get(err)) || [];
/** A system or library code of the list, or null. */
const knownCode = (code) => (typeof code === 'string' && CODES.has(code) ? code : null);

function read(value, key) { try { return value?.[key]; } catch { return undefined; } }

function label(err) {
  const name = read(read(err, 'constructor'), 'name');
  return knownCode(read(err, 'code')) || (typeof name === 'string' && CLASSES.has(name) ? name : 'unknown');
}

/** `index.cjs:1541`: the first frame in a .cjs file of this folder. Only when the stack begins with exactly this error's
 *  own message, so that the frames are told from the text above them. */
function place(err) {
  const stack = read(err, 'stack'), message = read(err, 'message');
  if (typeof stack !== 'string' || typeof message !== 'string') return null;
  const head = /^[A-Za-z]+(?: \[[A-Z_]+\])?/.exec(stack)?.[0];
  if (!head) return null;
  const top = message ? `${head}: ${message}\n` : `${head}\n`;
  if (!stack.startsWith(top)) return null;
  for (const line of stack.slice(top.length).split('\n')) {
    const at = /^\s+at (?:.*\()?(?:file:\/\/)?(\/.*\.cjs):(\d{1,5}):\d{1,6}\)?$/.exec(line);
    if (!at || path.dirname(at[1]) !== __dirname) continue;
    return fs.existsSync(at[1]) ? `${path.basename(at[1])}:${at[2]}` : null;
  }
  return null;
}

/** One line for the log. */
function startupFault(step, err) {
  const chain = [];
  for (let e = err; chain.length < MAX_CAUSES && (chain.length === 0 || (e !== null && typeof e === 'object')); e = read(e, 'cause')) chain.push(label(e));
  const status = read(err, 'status'), why = reasonOf(err).join(' '), at = place(err);
  return [`step=${step}`, `cause=${chain.join('<')}`, isStatus(status) ? `status=${status}` : '', why ? `why=${why}` : '', at ? `at=${at}` : '']
    .filter(Boolean).join(' ');
}

/** For a `catch`: notes the first step that failed and passes the error on. */
function createSteps(first) {
  let step = first, failed = null;
  return {
    now(name) { step = name; },
    failing: (name) => (err) => { failed ??= name; throw err; },
    fault: (err) => startupFault(failed ?? step, err),
  };
}

/** Resolves once `server` listens; rejects with the error when it cannot (its port is taken, say), which otherwise comes as
 *  an event that nobody hears. */
function listening(server) {
  if (server.listening) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const open = () => { server.off('error', failed); resolve(); };
    const failed = (err) => { server.off('listening', open); reject(err); };
    server.once('listening', open);
    server.once('error', failed);
  });
}

module.exports = { startupFault, createSteps, because, reasonOf, knownCode, listening };
