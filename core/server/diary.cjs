'use strict';
// ── The Diary sidecar, as seen from noevia ────────────────────────────────
// Every call to the diary-companion carries the tenant: diaryHeaders() puts
// the user id, the legacy-owner marker and the user's own storage descriptor
// on the request, or a blocked descriptor when that storage fails the
// member-origin policy, plus (DIARY_TENANT_KEY set) a signed tenant assertion. The corpus-source adapter is the Diary tab's read
// side. (The connector bridge, which ran one file operation as a given
// user for a verified credential, is the Rust front's since #2206.)
//
// Nothing here writes on its own: writes go through the sidecar's own
// journaled endpoints.

/**
 * @param {object} deps
 * @param {object} deps.fs
 * @param {object} deps.path
 * @param {(url:string, init:object, timeoutMs?:number) => Promise<{ok:boolean,status:number,body:any}>} deps.fetchJson
 * @param {string} deps.DIARY_BASE
 * @param {string} deps.DIARY_TOKEN
 * @param {string} [deps.DIARY_TENANT_KEY]  HMAC key for the per-request tenant assertion (M2)
 * @param {string} deps.DIARY_SOURCE      must be 'sidecar'; any other value throws at startup
 * @param {object} deps.requestScope        AsyncLocalStorage carrying { workspace, authn }
 * @param {object} deps.authService
 * @param {(authn, url:string) => boolean} deps.endpointApproved
 */
function createDiary({ fs, path, fetchJson, DIARY_BASE, DIARY_TOKEN, DIARY_TENANT_KEY = '', DIARY_SOURCE, requestScope, authService, endpointApproved }) {
  const { ASSERTION_HEADER, signTenantAssertion, storageSecretRef } = require('./diary-tenant-assertion.cjs');

  // Storage header policy (#292). Blocked and local descriptors never carry a
  // secret. Without DIARY_TENANT_KEY the remote credential rides on every call,
  // as before M2 (an older sidecar needs it). With the key set, a remote
  // descriptor carries only secretRef, and the secret itself is attached only
  // when the caller asks for it: withStorageCredential() retries once with it
  // after the sidecar answers 428 (it holds no tenant state for that ref).
  function storageDescriptor(userId, storage, includeSecret) {
    // Not the former Diary folders (noevia#4540): the Diary service has no use for them, and to it this is still the same storage.
    const { formerFolders: _former, ...own } = storage;
    const { secret, ...rest } = own;
    if (storage.kind === 'local') return rest;
    if (!DIARY_TENANT_KEY) return own;
    const ref = secret ? storageSecretRef(DIARY_TENANT_KEY, userId, secret) : '';
    return includeSecret && secret ? { ...rest, secretRef: ref, secret } : { ...rest, secretRef: ref };
  }

  function sign(h, method, url, body) {
    if (DIARY_TENANT_KEY && h['X-Cowork-User-ID']) h[ASSERTION_HEADER] = signTenantAssertion({ key: DIARY_TENANT_KEY, method, url, headers: h, body });
    return h;
  }

  /**
   * Headers for one Diary request. Pass the method and URL actually requested:
   * with DIARY_TENANT_KEY set, the tenant assertion (v2) is bound to them, to
   * the query and, for JSON, to `body`: pass the exact buffered string/Buffer
   * that fetch will send. A non-JSON `contentType` (ZIP upload) signs "stream".
   * Inside a request scope every call names the tenant: the sidecar refuses
   * the header-less DIARY_LEGACY_USER_ID fallback when keyed.
   * @param {string} [method]
   * @param {string} [url]
   * @param {{ secret?: boolean, body?: string|Buffer, contentType?: string, storageRetry?: boolean }} [opts]
   *   secret: attach the remote storage secret (428 retry, backup)
   *   storageRetry: the person pressed Retry (#1168), so the sidecar may reset a rejected-login cool-down
   */
  function diaryHeaders(method = 'GET', url = '', { secret = false, body, contentType = 'application/json', storageRetry = false } = {}) {
    const h = { 'Content-Type': contentType };
    if (storageRetry === true) h['X-Cowork-Storage-Retry'] = '1';
    if (DIARY_TOKEN) h.Authorization = `Bearer ${DIARY_TOKEN}`;
    const workspace = requestScope.getStore()?.workspace;
    if (workspace) {
      h['X-Cowork-User-ID'] = workspace.userId;
      if (fs.existsSync(path.join(workspace.dir, 'migration.json'))) h['X-Cowork-Legacy-Owner'] = '1';
      const storage = authService.getStorage(workspace.userId, true);
      if (storage.kind !== 'local' && !endpointApproved(requestScope.getStore()?.authn, storage.baseUrl)) {
        // The sidecar may serve an already-active app diary, but must never
        // resolve a legacy remote or send credentials to this rejected endpoint.
        h['X-Cowork-Storage-Blocked'] = '1';
        h['X-Cowork-Storage'] = Buffer.from(JSON.stringify({ kind: 'blocked' })).toString('base64url');
        return sign(h, method, url, body);
      }
      h['X-Cowork-Storage'] = Buffer.from(JSON.stringify(storageDescriptor(workspace.userId, storage, secret))).toString('base64url');
    }
    return sign(h, method, url, body);
  }

  /** Bearer, tenant id and assertion only: for calls that must not carry storage (tenant deletion). */
  function tenantHeaders(userId, method, url) {
    const h = { 'X-Cowork-User-ID': userId };
    if (DIARY_TOKEN) h.Authorization = `Bearer ${DIARY_TOKEN}`;
    return sign(h, method, url);
  }

  /**
   * Run `send(withSecret)` once without the storage secret and, when the
   * sidecar answers 428 (no cached state for this credential ref), once more
   * with it. `send` must rebuild its headers each time: the retry is re-signed
   * with a fresh nonce over the same buffered body. Works for fetchJson results and fetch Responses alike.
   */
  async function withStorageCredential(send) {
    const first = await send(!DIARY_TENANT_KEY);
    if (!DIARY_TENANT_KEY || first?.status !== 428) return first;
    try { await first.body?.cancel?.(); } catch { /* fetchJson bodies are plain objects */ }
    return send(true);
  }

  /** fetchJson against the sidecar with tenant headers and the 428 retry. */
  function diaryFetchJson(url, { method = 'GET', body, storageRetry = false, signal } = {}, timeoutMs) {
    // `signal`: the caller's request going away (chat port S8 review: the front closes the call when its admission lease
    // is lost), which ends the sidecar call instead of letting it run to its timeout.
    return withStorageCredential((secret) => fetchJson(url, { method, headers: diaryHeaders(method, url, { secret, body, storageRetry }), body, ...(signal ? { signal } : {}) }, timeoutMs));
  }

  // ── Corpus-source adapter (Diary tab reads) ────────────────────────────────
  // Contract: readMonth(id) → {todayLog, standing}. (The month list and /api/diary/today are the Rust
  // front's, #2185: noevia-rs crates/server-diary.)
  // The only source is 'sidecar' (Nextcloud via diary-companion's read API). Any other
  // DIARY_SOURCE fails at startup rather than serving a stub that throws on every read.
  // WRITES are never here — they go through the sidecar pipeline via the diary alias.
  if (DIARY_SOURCE !== 'sidecar') {
    throw new Error(`Unsupported DIARY_SOURCE '${DIARY_SOURCE}': only 'sidecar' is supported (unset DIARY_SOURCE to use it)`);
  }
  const corpusSource = {
    name: 'sidecar',
    async readMonth(monthId) {
      const q = monthId ? `?month=${encodeURIComponent(monthId)}` : '';
      const r = await diaryFetchJson(`${DIARY_BASE}/api/day${q}`, {}, 15000);
      if (!r.ok) throw new Error(`sidecar ${r.status}`);
      // Whole-month mode returns { month, log }; today mode returns { today_log }.
      const log = (r.body && (r.body.log ?? r.body.today_log)) || '';
      return { todayLog: log, standing: (r.body && r.body.standing) || '' };
    },
  };

  /**
   * Bearer only, no tenant and no storage: for the sidecar's service-wide internal endpoints
   * (#1636 /api/internal/embedding), which act on every tenant's index and never on one tenant's data.
   */
  function serviceHeaders() {
    const h = { 'Content-Type': 'application/json' };
    if (DIARY_TOKEN) h.Authorization = `Bearer ${DIARY_TOKEN}`;
    return h;
  }

  return { diaryHeaders, tenantHeaders, serviceHeaders, withStorageCredential, diaryFetchJson, corpusSource };
}

module.exports = { createDiary };
