'use strict';
// An execution-local fence survives every credential/connection await. All write-capable
// executors call send synchronously at their outbound boundary, including each retry.
// A write the front performs (Drive, the coworker page save, an MCP call it runs: noevia-rs#566) is
// not done when it is sent: the front awaits its own credentials and connections, and may retry. So
// the fence travels with it as a lease id (`outbound(id)`, sent as `writeFence`), open while the send
// is outstanding, and the front asks for it (POST FENCE_PATH {id} -> {open}) right before every effect
// it performs, each retry included. A front that refused a write on a closed fence answers
// FENCED_STATUS {fenced: true}, read as this fence's refusal (refusedByFront).
const crypto = require('node:crypto');
const { AsyncLocalStorage } = require('node:async_hooks');
const scope = new AsyncLocalStorage();
const CODE = 'APPROVAL_REVOKED';
const FENCE_PATH = '/internal/chat/tools/fence';
const FENCED_STATUS = 409;
const LEASE = /^[0-9a-f]{32}$/;
const leases = new Map();
let shuttingDown = false;
const shutdownController = new AbortController();
const closed = () => Object.assign(Error('The permission changed before the write was sent; tool was not run. Ask again.'), { code: CODE });
/** sbstndalton/noevia#3276: close every active write fence, abort in-flight Node writes, and fail closed
 *  for all subsequent sends/renewals as soon as graceful shutdown begins. */
function beginShutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  leases.clear();
  shutdownController.abort(closed());
}
// noevia#3114: a send outside any fence still takes a lease, open exactly while that send is outstanding, so every
// request to the front carries `writeFence` (the front refuses a write-class request without one) and a late retry
// the front makes after core stopped waiting is refused.
const OUTSTANDING = Object.freeze({ open: () => true });
function send(outbound) {
  if (shuttingDown) throw closed();
  const fence = scope.getStore() || OUTSTANDING;
  if (!fence.open()) throw closed();
  const id = crypto.randomBytes(16).toString('hex');
  leases.set(id, fence);
  let out;
  try { out = outbound(id, shutdownController.signal); } catch (error) { leases.delete(id); throw error; }
  return Promise.resolve(out).finally(() => { leases.delete(id); });
}
/** Whether lease `id` names a send still outstanding whose fence is open now (unknown, ended or throwing: closed). */
function leaseOpen(id) {
  if (shuttingDown) return false;
  const fence = typeof id === 'string' && LEASE.test(id) ? leases.get(id) : undefined;
  if (!fence) return false;
  try { return fence.open() === true; } catch { return false; }
}
/** noevia#3195: `leaseOpen`, but a lease whose fence is closed only because its trust window ran out is asked again
 *  (fence.renew(): a fresh check at the front) before it is refused. The answer is read with no await after it. */
async function leaseRenew(id) {
  if (shuttingDown) return false;
  const fence = typeof id === 'string' && LEASE.test(id) ? leases.get(id) : undefined;
  if (!fence || typeof fence.renew !== 'function') return false;
  try {
    if ((await fence.renew()) !== true) return false;
    return !shuttingDown && leases.get(id) === fence && fence.open() === true;
  } catch { return false; }
}
/** The front's answer to a write it refused at its own effect boundary, the fence closed meanwhile. */
const refusedByFront = (res) => !!res && res.status === FENCED_STATUS && res.body?.fenced === true;
/** `writeFence` for the request to the front: only when a lease was taken. */
const field = (id) => (id ? { writeFence: id } : {});
module.exports = { CODE, FENCE_PATH, FENCED_STATUS, LEASE, send, leaseOpen, leaseRenew, refusedByFront, closed, field,
  beginShutdown, isShuttingDown: () => shuttingDown, shutdownSignal: () => shutdownController.signal,
  run: (fence, execute) => scope.run(fence || null, execute), leases: () => leases.size };
