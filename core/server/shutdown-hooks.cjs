'use strict';
// What this process does when it is told to stop (SIGTERM, SIGINT): its hooks run (each may be async), bounded
// by one time limit, and then the signal is sent again so the process ends the default way. The listeners are
// once-listeners: a second signal while the hooks run ends the process at once.
// Strictly below rs/bins/noevia-server/src/node_presence.rs SETTLE (2500 ms), leaving a 500 ms margin
// for signal delivery and process exit before the front can observe 2.5 s of refused connects (#3276).
const ABSENCE_SETTLE_MS = 2500;
const DEFAULT_TIMEOUT_MS = 2000;
const MAX_TIMEOUT_MS = 2000;

function createShutdownHooks({ proc = process, timeoutMs = DEFAULT_TIMEOUT_MS, signals = ['SIGTERM', 'SIGINT'] } = {}) {
  const effectiveTimeoutMs = Number.isFinite(timeoutMs) && timeoutMs > 0
    ? Math.min(timeoutMs, MAX_TIMEOUT_MS)
    : DEFAULT_TIMEOUT_MS;
  const hooks = [];
  let running = null;
  /** Runs every hook once, in parallel; a hook that throws or does not finish within the limit does not hold the rest. */
  function run() {
    if (running) return running;
    const started = hooks.map((hook) => { try { return Promise.resolve(hook()).catch(() => {}); } catch { return Promise.resolve(); } });
    let timer;
    const limit = new Promise((resolve) => { timer = setTimeout(resolve, effectiveTimeoutMs); });
    running = Promise.race([Promise.all(started), limit]).then(() => { clearTimeout(timer); });
    return running;
  }
  function install() {
    for (const signal of signals) proc.once(signal, () => { run().finally(() => proc.kill(proc.pid, signal)); });
  }
  return { add: (hook) => { hooks.push(hook); }, run, install };
}

module.exports = { createShutdownHooks, ABSENCE_SETTLE_MS, DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS };
