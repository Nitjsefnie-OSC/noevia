'use strict';
// Durable, text-free record of System-One decisions (routing role/margin, supervision action),
// so real distributions survive container recreation — `docker logs` is wiped by every deploy.
// Callers pass only the fields they already log; nothing here adds message text. Bounded: one
// current file plus one rotated file, each at most `maxBytes`. Never throws into a chat turn.
const fs = require('node:fs'), path = require('node:path');

// One writer at a time across processes (#3102). The front (noevia-server, chat_framing_native.rs
// `decision_log`) appends to the same file and rotates to the same backup, under the same protocol:
// - `<file>.lock` is created exclusively (O_CREAT|O_EXCL) around the size check, the rotation and the
//   append; it holds a token unique to its holder, and the holder records its (dev, ino).
// - A lock older than LOCK_STALE_MS (its writer died holding it) is reclaimed only under `<lock>.reap`,
//   itself created exclusively: the reaper re-reads the lock there and removes it only if it is still the
//   same stale file, then takes the lock before giving `.reap` back. Two reapers can never both break
//   (one of them a live successor's) lock.
// - A holder gives the lock back under `.reap` too, and only if the lock is still its own (same dev, ino
//   and token): a holder stalled past LOCK_STALE_MS whose lock was reclaimed never removes its successor's.
//   It also re-checks that it still holds the lock just before rotating.
// A writer that cannot take the lock within LOCK_WAIT_MS still appends its line but never rotates: the
// line is kept and the backup is never replaced unlocked. A `.reap` (held for microseconds) is itself
// reclaimed once stale; its holder died between two system calls.
const LOCK_SUFFIX = '.lock', REAP_SUFFIX = '.reap', LOCK_WAIT_MS = 250, LOCK_STALE_MS = 5000;
const NOFOLLOW = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0);
const pause = (() => { const cell = new Int32Array(new SharedArrayBuffer(4)); return (ms) => Atomics.wait(cell, 0, 0, ms); })();
let serial = 0;

/** Creates `file` exclusively with a fresh token: its handle, or null when it exists. Throws otherwise. */
function createExclusive(file) {
  let fd; try { fd = fs.openSync(file, 'wx', 0o600); } catch (e) { if (e.code === 'EEXIST') return null; throw e; }
  try {
    const id = `${process.pid}:${Date.now()}:${++serial}:${Math.random().toString(36).slice(2)}`;
    fs.writeSync(fd, id);
    const st = fs.fstatSync(fd);
    return { path: file, dev: st.dev, ino: st.ino, id };
  } catch (e) { try { fs.unlinkSync(file); } catch { /* gone */ } throw e; }
  finally { fs.closeSync(fd); }
}

const same = (a, b) => a.dev === b.dev && a.ino === b.ino;
const isStale = (st, stale) => Date.now() - st.mtimeMs > stale; // file times are wall-clock
const statOf = (file) => { try { return fs.lstatSync(file); } catch { return null; } };

/** Whether `held.path` is still the very file `held` created (dev, ino and token). */
function owns(held) {
  const st = statOf(held.path);
  if (!st || !same(st, held)) return false;
  try { return fs.readFileSync(held.path, { encoding: 'utf8', flag: NOFOLLOW }) === held.id; } catch { return false; }
}

/** Runs `fn` holding `<lock>.reap` and returns its result, or undefined when not taken by `until`. */
function withReap(lock, stale, until, fn) {
  const file = lock + REAP_SUFFIX;
  for (;;) {
    const reap = createExclusive(file);
    if (reap) {
      try { return fn(); } finally { if (owns(reap)) { try { fs.unlinkSync(file); } catch { /* gone */ } } }
    }
    const st = statOf(file);
    if (st && isStale(st, stale)) {
      const again = statOf(file);
      if (again && same(again, st) && isStale(again, stale)) { try { fs.unlinkSync(file); } catch { /* gone */ } }
    }
    if (performance.now() >= until) return undefined;
    pause(1);
  }
}

/** Takes `lock` (its handle) or gives up after `wait` ms (null); never throws. */
function takeLock(lock, { wait = LOCK_WAIT_MS, stale = LOCK_STALE_MS } = {}) {
  const until = performance.now() + wait;
  try {
    for (;;) {
      const held = createExclusive(lock);
      if (held) return held;
      const seen = statOf(lock);
      if (seen && isStale(seen, stale)) {
        const got = withReap(lock, stale, until, () => {
          const now = statOf(lock);
          if (now && !(same(now, seen) && isStale(now, stale))) return null; // reclaimed and taken meanwhile
          if (now) fs.unlinkSync(lock);
          return createExclusive(lock);
        });
        if (got) return got;
      }
      if (performance.now() >= until) return null;
      pause(1);
    }
  } catch { return null; }
}

/** Gives `held` back: removed under `.reap`, and only while it is still the holder's own file. */
function releaseLock(held, { wait = LOCK_WAIT_MS, stale = LOCK_STALE_MS } = {}) {
  try {
    withReap(held.path, stale, performance.now() + wait, () => { if (owns(held)) fs.unlinkSync(held.path); });
  } catch { /* left to go stale */ }
}

function createDecisionLog({ dir, name = 'system-one-decisions.jsonl', maxBytes = 1024 * 1024, now = () => new Date(), echo = console.info, lockWaitMs = LOCK_WAIT_MS } = {}) {
  const file = path.join(dir, name), lock = file + LOCK_SUFFIX;
  return function record(kind, entry) {
    try { echo?.(`[system-one] ${kind}`, JSON.stringify(entry)); } catch { /* console gone */ }
    let held = null;
    try {
      const line = JSON.stringify({ at: now().toISOString(), kind, ...entry }) + '\n';
      held = takeLock(lock, { wait: lockWaitMs });
      let size = 0; try { size = fs.statSync(file).size; } catch { /* first write */ }
      if (held && size + Buffer.byteLength(line) > maxBytes && owns(held)) fs.renameSync(file, `${file}.1`);
      fs.appendFileSync(file, line, { mode: 0o600 });
    } catch { /* a full disk must not break a chat */ }
    finally { if (held) releaseLock(held, { wait: lockWaitMs }); }
  };
}

/**
 * Summary for reading back: counts by selection and fallback, the text-free fallback causes
 * (#682), margin buckets, tool-gate reasons and resend outcomes.
 */
function summarize(lines) {
  const out = { route: { n: 0, selected: {}, fellBack: {}, cause: {}, margin: { '<0.05': 0, '0.05-0.2': 0, '>=0.2': 0 } },
    supervise: { n: 0, action: {}, fellBack: {}, cause: {} }, toolGate: { n: 0, source: {}, reason: {}, cause: {} },
    outcome: { n: 0, event: {}, previousRole: {} }, chatPath: { n: 0, path: {}, reason: {} } };
  const bump = (bucket, key) => { if (key !== undefined && key !== null) bucket[key] = (bucket[key] || 0) + 1; };
  for (const raw of lines) {
    let e; try { e = JSON.parse(raw); } catch { continue; }
    if (e === null) continue; // #2777: a torn line can parse as null
    if (e.kind === 'route') {
      const r = out.route; r.n++; bump(r.selected, e.selected); bump(r.fellBack, e.fellBack || null); bump(r.cause, e.cause || null);
      if (typeof e.margin === 'number') r.margin[e.margin < 0.05 ? '<0.05' : e.margin < 0.2 ? '0.05-0.2' : '>=0.2']++;
    } else if (e.kind === 'supervise') {
      const s = out.supervise; s.n++; bump(s.action, e.action); bump(s.fellBack, e.fellBack || null); bump(s.cause, e.cause || null);
    } else if (e.kind === 'tool-gate' && e.event === 'decision') {
      const g = out.toolGate; g.n++; bump(g.source, e.source); bump(g.reason, e.reason || null); bump(g.cause, e.cause || null);
    } else if (e.kind === 'chat-path') {
      const c = out.chatPath; c.n++; bump(c.path, e.path); bump(c.reason, e.reason || null);
    } else if (e.kind === 'outcome') {
      const o = out.outcome; o.n++; bump(o.event, e.event); bump(o.previousRole, e.previousRole || null);
    }
  }
  return out;
}

module.exports = { createDecisionLog, summarize, takeLock, releaseLock, LOCK_SUFFIX, REAP_SUFFIX, LOCK_STALE_MS };

if (require.main === module) {
  // node decision-log.cjs /app/server/ui-data  → a summary, no individual rows printed.
  const dir = process.argv[2] || path.join(__dirname, 'ui-data');
  const read = (f) => { try { return fs.readFileSync(path.join(dir, f), 'utf8').split('\n').filter(Boolean); } catch { return []; } };
  console.log(JSON.stringify(summarize([...read('system-one-decisions.jsonl.1'), ...read('system-one-decisions.jsonl')]), null, 1));
}
