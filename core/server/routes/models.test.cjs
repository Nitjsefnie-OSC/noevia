'use strict';
// The model routes over a fake adapter and service: the administrator gate on every write,
// the proxy with its cached folder scan, and the words each refusal keeps. The numbers and
// the role config are models.test.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { Readable } = require('node:stream');
const { EventEmitter } = require('node:events');
const { createModelRoutes, STATS_REFUSAL, AUTO_ROLES_REFUSAL } = require('./models.cjs');
const { createModelService } = require('../models.cjs');
const modelSystem = require('../model-system.cjs');

// Owner order 2026-12-01: the system model is the section whose role says so, never one whose name does. These
// tests use the former routing model's name and a router section for it, so they mark both by role.
test.beforeEach(() => modelSystem.rememberSectionRoles(JSON.stringify({ laya_multilingual_f16: 'system-routing', 'laya-router-section': 'system-routing' })));
test.afterEach(() => modelSystem.rememberSectionRoles(''));

// A workspace-shaped test double (autoRoles + saveAutoRoles), for tests that pass
// `otherWorkspaces` to check clearRoleReferences fixes every workspace it can see.
function makeWorkspace(autoRoles = null) {
  return { autoRoles, saves: 0, saveAutoRoles() { this.saves += 1; } };
}

function fixture({ env = {}, enabled = true, kind = 'llamacpp', manager = {}, workspace = { userId: 'u1' }, catalogue = [{ name: 'm' }], servedCatalogue = async () => catalogue, modelsInstalled = async () => [{ name: 'm', loaded: true }], initialRoles = null, initialLastLoaded = null, otherWorkspaces = [], inferenceBudget = null, idleUnload = null, sweepGuardOptions, fetchReply = null, machineModels = undefined } = {}) {
  const sent = [], headers = [], fetched = [], invalidations = [];
  let lastRes = null;
  const scan = new Map();
  let refreshes = 0;
  const roles = { current: initialRoles, warmed: undefined };
  const lastLoaded = { current: initialLastLoaded };
  // clearRoleReferences below delegates to the REAL createModelService implementation (fallback,
  // unset-when-both-required-empty, every workspace) instead of a hand test-double reimplementing
  // that logic — a drift between the two previously would never have shown up here. `roles.current`
  // stays the bridge the rest of this fixture (autoRoles/setAutoRoles, and every existing test's
  // assertions on `f.roles.current`) already reads and writes.
  const roleWorkspace = { get autoRoles() { return roles.current; }, set autoRoles(v) { roles.current = v; }, saveAutoRoles() {} };
  const roleService = createModelService({
    fetchJson: async () => ({ ok: false }), env: {}, modelManager: { enabled: false, requireEnabled() { throw new Error('model management is disabled'); } },
    currentWorkspace: () => roleWorkspace, autoRolesWriter: async (_user,name) => require('../../tests/server/auto-roles-native.cjs').clear([roleWorkspace,...otherWorkspaces],name),
  });
  const modelManager = {
    enabled, kind, capabilities: { routing: true },
    stats: async () => ({ ok: true, body: { scope: 'engine', tokens_per_second: 41.5, mtp: [] } }),
    systemStats: async () => ({ ok: true, body: { cpu_percent: 12, vram_gb: 7.5 } }),
    health: async () => ({ ok: true, body: { all_models_loaded: [] } }),
    metrics: async () => ({ ok: false }),
    listModels: async () => ({ ok: true, body: { data: [] } }),
    downloads: async () => ({ ok: true, body: { jobs: [{ id: 'j1', model_name: 'm', percent: 40, status: 'running' }] } }),
    pull: async ({ modelName }) => ({ ok: true, body: { id: 'pull-1', modelName } }),
    deleteModel: async () => ({ ok: false, status: 500 }),
    load: async () => ({ ok: true }), unload: async () => ({ ok: true }),
    ...manager,
  };
  const routes = createModelRoutes({
    json: (res, status, body) => { sent.push({ status, body }); },
    readBody: async (req) => { let s = ''; for await (const c of req) s += c; return s; },
    readJson: async (req) => { let s = ''; for await (const c of req) s += c; return s ? JSON.parse(s) : {}; },
    fetchJson: async (url, init) => { fetched.push({ url, init }); return fetchReply ? fetchReply(url, init) : { ok: true, status: 200, body: { models: ['a'] } }; },
    env, modelManager, inferenceBudget, idleUnload, sweepGuardOptions, ...(machineModels ? { machineModels } : {}),
    missingRoles: (r, catalogue) => ({ roles: r, catalogue }),
    currentWorkspace: () => workspace,
    service: {
      modelScanCache: scan, refreshModelScan: () => { refreshes += 1; },
      autoRoles: () => roles.current, setAutoRoles: (next) => { roles.current = next; }, ensureRolesLoaded: () => { roles.warmed = true; },
      servedCatalogue, modelsInstalled, invalidateModelReads: () => { invalidations.push(Date.now()); },
      deriveUserModelName: (c) => `user.${c}`,
      lastLoadedModel: () => lastLoaded.current,
      clearLastLoadedModel: (name) => { if (lastLoaded.current === name) lastLoaded.current = null; },
      clearRoleReferences: (name) => roleService.clearRoleReferences(name),
      // R3-0: the service's own fallback path (no front writer): clear this process's copies.
      forgetModelState: async (name) => { if (lastLoaded.current === name) lastLoaded.current = null; if (typeof modelManager.forgetIdentity === 'function') modelManager.forgetIdentity(name); },
    },
  });
  const call = (method, path, body, role = 'member', search = '') => {
    const req = Readable.from(body === undefined ? [] : [Buffer.from(typeof body === 'string' ? body : JSON.stringify(body))]);
    req.method = method;
    const res = Object.assign(new EventEmitter(), { setHeader: (k, v) => headers.push([k, v]) });
    lastRes = res;
    return routes(req, res, { path, authn: { user: { id: 'u1', role } }, url: new URL(`http://localhost${path}${search}`) });
  };
  return { call, sent, headers, fetched, scan, invalidations, response: () => lastRes, refreshes: () => refreshes, roles, lastLoaded, ready: routes.sweepAdopted };
}

test('every write under /api/models/ is refused for members before anything else is looked at', async () => {
  const f = fixture();
  assert.equal(await f.call('POST', '/api/models/anything-at-all'), true);
  assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'administrator required' } });
  assert.equal(await f.call('HEAD', '/api/models/downloads'), false, 'the front owns the residual HEAD');
  assert.equal(await f.call('GET', '/api/model'), false);
  assert.equal(await f.call('DELETE', '/api/auto-roles'), false, 'an unhandled method keeps falling through');
});

test('the roles round-trip and warm up; the front\'s model reads are not answered here (#2187)', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  // GET /api/models/capabilities and /hardware are the Rust front's (rust-models.cjs refuses them
  // before this module); nothing here answers them.
  assert.equal(await f.call('GET', '/api/models/capabilities', undefined, 'admin'), false);
  assert.equal(await f.call('GET', '/api/models/hardware', undefined, 'admin'), false);
  assert.equal(await f.call('PUT', '/api/models/hardware', {}, 'admin'), false);
  // The GET is the Rust front's (#2190 close-out, rust-auto-roles.cjs); the PUT is still this module's.
  await f.call('GET', '/api/auto-roles');
  assert.deepEqual(f.sent.pop(), { status: 503, body: AUTO_ROLES_REFUSAL });
  assert.equal(f.sent.length, 0);
  await f.call('PUT', '/api/auto-roles', { fast: 'm', smart: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status:503, body:require('../rust-auto-roles-write.cjs').ROUTE_REFUSAL });
  assert.equal(f.roles.current,null); assert.equal(f.roles.warmed,undefined);
});

test('remaining model manager proxy paths preserve administrator/config/path/token and write invalidation',async()=>{
 const unset=fixture();await unset.call('GET','/api/model-manager/sections',undefined,'admin');assert.equal(unset.sent.pop().status,404);
 const f=fixture({env:{MODEL_LOADER_URL:'http://loader/',MODEL_LOADER_TOKEN:'tok'}});
 await f.call('GET','/api/model-manager/sections');assert.equal(f.sent.pop().status,403);
 await f.call('GET','/api/model-manager/../secret',undefined,'admin');assert.equal(f.sent.pop().status,400);
 await f.call('GET','/api/model-manager/sections',undefined,'admin');assert.equal(f.fetched[0].url,'http://loader/api/v1/sections');assert.equal(f.fetched[0].init.headers['X-Model-Loader-Token'],'tok');
 f.scan.set('models',{body:{models:['existing']}});await f.call('POST','/api/model-manager/sections/x/safe-defaults','{}','admin');assert.equal(f.scan.has('models'),false);
});

test('the model-manager delete proxy rejects a system model by its scanned key, even though keys are opaque', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-laya', modelId: 'laya_multilingual_f16', sections: ['laya_multilingual_f16'] },
    { key: 'k-synthetic', modelId: 'synthetic', sections: ['synthetic'] },
  ] } });
  await f.call('POST', '/api/model-manager/models/delete', { models: ['k-laya'] }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
  assert.equal(f.fetched.length, 0, 'the model management service is never called for a blocked delete');
  await f.call('POST', '/api/model-manager/models/delete', { models: ['k-synthetic'] }, 'admin');
  assert.equal(f.sent.pop().status, 200, 'an ordinary model still deletes through the proxy');
  assert.equal(f.fetched.length, 1);
});

// #302 follow-up: on llama.cpp, a folder-configured model (source: 'preset' in modelsInstalled,
// listed only through the folder scan) is deleted through THIS proxy — LibraryTab's DeleteModel
// only calls POST /api/models/delete when canDelete !== false && source !== 'preset'. Without
// the same cleanup running here, #302 stayed broken for every folder model on a live llama.cpp
// engine (the common case), even though the direct /api/models/delete route was fixed.
test('#336: the model-manager delete proxy also refuses the configured embedding model by its scanned key, with 409', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader', EMBEDDING_MODEL: 'nomic-embed-text-v1' } });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-embed', modelId: 'nomic-embed-text-v1', sections: ['nomic-embed-text-v1'] },
    { key: 'k-synthetic', modelId: 'synthetic', sections: ['synthetic'] },
  ] } });
  await f.call('POST', '/api/model-manager/models/delete', { models: ['k-embed'] }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 409, body: { error: 'A running sidecar (embedding or reranking) depends on this model — not deleted', errorId: 'modelInUse', service: 'embedding' } });
  assert.equal(f.fetched.length, 0, 'the model management service is never called for a blocked delete');
  await f.call('POST', '/api/model-manager/models/delete', { models: ['k-synthetic'] }, 'admin');
  assert.equal(f.sent.pop().status, 200, 'an ordinary model still deletes through the proxy');
});

test('the model-manager delete proxy runs the same unload/roles/identity cleanup as /api/models/delete, for a source:"preset" folder model', async () => {
  const forgotten = [];
  const f = fixture({
    env: { MODEL_LOADER_URL: 'http://loader' },
    manager: {
      unload: async (name) => ({ ok: name === 'Folder-Model' }),
      forgetIdentity: (name) => forgotten.push(name),
    },
    initialRoles: { fast: 'Folder-Model', smart: 'keep-smart' },
    initialLastLoaded: 'Folder-Model',
  });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'f/folder-model.gguf', modelId: 'Folder-Model', sections: ['Folder-Model'] },
  ] } });
  await f.call('POST', '/api/model-manager/models/delete', { models: ['f/folder-model.gguf'] }, 'admin');
  const sent = f.sent.pop();
  assert.equal(sent.status, 200);
  assert.equal(sent.body.unloaded, true, 'the engine model behind the deleted file was unloaded');
  assert.deepEqual(sent.body.rolesCleared, ['fast']);
  assert.deepEqual(f.roles.current, { fast: 'keep-smart', smart: 'keep-smart' }, 'the persisted role config actually fell back, not a stub');
  assert.equal(f.lastLoaded.current, null, 'the deleted model is no longer the no-model-selected default');
  assert.deepEqual(forgotten, ['Folder-Model'], 'the identity cache entry for the deleted engine model was dropped');
  assert.equal(f.scan.has('models'), false, 'the folder scan cache is dropped so the deleted model is not still listed');
});

test('the model-manager delete proxy cleanup covers every section a deleted file backed, and never touches unrelated roles', async () => {
  const unloadedNames = [];
  const f = fixture({
    env: { MODEL_LOADER_URL: 'http://loader' },
    manager: { unload: async (name) => { unloadedNames.push(name); return { ok: true }; } },
    initialRoles: { fast: 'keep', smart: 'section-b' },
  });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'f/multi.gguf', modelId: 'multi', sections: ['section-a', 'section-b'] },
  ] } });
  await f.call('POST', '/api/model-manager/models/delete', { models: ['f/multi.gguf'] }, 'admin');
  const sent = f.sent.pop();
  assert.equal(sent.status, 200);
  assert.deepEqual(sent.body.rolesCleared, ['smart']);
  assert.deepEqual(new Set(unloadedNames), new Set(['multi', 'section-a', 'section-b']), 'every resolved id (modelId and each section) is offered for unload');
  assert.deepEqual(f.roles.current, { fast: 'keep', smart: 'keep' });
});

test('the model-manager sections proxy rejects delete and rename of a Laya section, never forwarding them', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-laya', modelId: 'laya_multilingual_f16', sections: ['laya_multilingual_f16'] },
    { key: 'k-synthetic', modelId: 'synthetic', sections: ['synthetic'] },
  ] } });
  await f.call('DELETE', '/api/model-manager/sections/laya_multilingual_f16', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
  assert.equal(f.fetched.length, 0, 'a blocked delete never reaches the model management service');
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-laya', modelId: 'laya_multilingual_f16', sections: ['laya_multilingual_f16'] },
    { key: 'k-synthetic', modelId: 'synthetic', sections: ['synthetic'] },
  ] } });
  await f.call('POST', '/api/model-manager/sections/laya_multilingual_f16/rename', { to: 'renamed' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
  assert.equal(f.fetched.length, 0, 'a blocked rename never reaches the model management service');
  // A cached scan section id that only resolves to Laya through its modelId is caught too.
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-router', modelId: 'router_a', sections: ['laya-router-section'] },
  ] } });
  await f.call('DELETE', '/api/model-manager/sections/laya-router-section', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
  assert.equal(f.fetched.length, 0);
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-synthetic', modelId: 'synthetic', sections: ['synthetic'] },
  ] } });
  await f.call('DELETE', '/api/model-manager/sections/synthetic', undefined, 'admin');
  assert.equal(f.sent.pop().status, 200, 'an ordinary section still deletes through the proxy');
  assert.equal(f.fetched.length, 1);
});

test('#336: the sections proxy refuses to delete the configured embedding model\'s section (409), but still allows renaming it', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader', EMBEDDING_MODEL: 'nomic-embed-text-v1' } });
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-embed', modelId: 'nomic-embed-text-v1', sections: ['nomic-embed-text-v1'] },
  ] } });
  await f.call('DELETE', '/api/model-manager/sections/nomic-embed-text-v1', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 409, body: { error: 'A running sidecar (embedding or reranking) depends on this model — not deleted', errorId: 'modelInUse', service: 'embedding' } });
  assert.equal(f.fetched.length, 0, 'a blocked delete never reaches the model management service');
  // Rename is out of scope for this delete guard; it still forwards.
  f.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-embed', modelId: 'nomic-embed-text-v1', sections: ['nomic-embed-text-v1'] },
  ] } });
  await f.call('POST', '/api/model-manager/sections/nomic-embed-text-v1/rename', { to: 'renamed' }, 'admin');
  assert.equal(f.sent.pop().status, 200, 'renaming the embedding model section is unaffected by the delete guard');
});

test('any write under /api/models/ drops the scan, and pull/delete/load keep their answers', async () => {
  const f = fixture();
  f.scan.set('models', { at: Date.now(), body: {} });
  await f.call('POST', '/api/models/pull', { checkpoint: 'org/m:q4' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { jobId: 'pull-1', modelName: 'user.org/m:q4' } });
  assert.equal(f.scan.has('models'), false);
  await f.call('POST', '/api/models/pull', {}, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'checkpoint required' } });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 502, body: { error: 'delete failed: 500', unloaded: true } }, 'a failed delete still reports whether the unload before it succeeded (#302 follow-up)');
  await f.call('POST', '/api/models/delete', { name: 'laya_multilingual_f16' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
  await f.call('POST', '/api/models/load', { name: 'm', mtp: true }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'Use the native preset editor to configure speculative decoding.' } });
  await f.call('POST', '/api/models/unload', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true } });
  await f.call('POST', '/api/models/load', '{', 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'invalid JSON' } });
  const off = fixture({ enabled: false });
  await off.call('POST', '/api/models/load', { name: 'm' }, 'admin');
  assert.deepEqual(off.sent.pop(), { status: 404, body: { error: 'model management is disabled' } });
  assert.equal(await off.call('HEAD', '/api/models/downloads'), false);
});

test('engine-specific routes say what is unavailable and guard the method', async () => {
  const f = fixture();
  // POST /api/models/presets/reload is the Rust front's (#2210; rust-model-maintenance.cjs refuses it before
  // authentication). A POST that reaches this route anyway gets the administrator check and a 405, not a reload.
  await f.call('POST', '/api/models/presets/reload', {}, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
  await f.call('POST', '/api/models/presets/reload', {}, 'member');
  assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'administrator required' } });
  await f.call('GET', '/api/models/presets/reload', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
  await f.call('GET', '/api/models/presets/reload', undefined, 'member');
  assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'Administrator required for shared model profiles' } });
  await f.call('POST', '/api/models/autotune', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 404, body: { error: 'Auto-tune is unavailable' } });
  await f.call('GET', '/api/models/preset', undefined, 'member');
  assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'Administrator required for shared model profiles' } });
  await f.call('GET', '/api/models/mtp-artifact', undefined, 'member', '?repo=bad');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'Invalid repository' } });
  assert.equal(await f.call('POST', '/api/models/installed', undefined, 'admin'), false, 'the residual method is no longer composed here');
  const native = fixture({ manager: { autotune: { statusFacts: () => assert.fail('Node must not compose public GET status') } } });
  await native.call('GET', '/api/models/autotune', undefined, 'admin', '?model=m');
  assert.deepEqual(native.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
});

// The Node auto-tune start is deleted: noevia-rs autoengine_tune.rs (tests/autoengine_tune.rs) owns the bulk queue
// and refuses the system routing model with the same text.

test('deleting a loaded model unloads first, clears its auto-role and the last-loaded default, and reports what changed', async () => {
  const calls = [];
  const f = fixture({
    manager: {
      unload: async (name) => { calls.push(['unload', name]); return { ok: true }; },
      deleteModel: async (name) => { calls.push(['delete', name]); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'm', loaded: true }, { name: 'other', loaded: false }],
    initialRoles: { fast: 'm', smart: 'other' },
    initialLastLoaded: 'm',
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true, unloaded: true, rolesCleared: ['fast'], presetRemoved: false } });
  assert.deepEqual(calls, [['unload', 'm'], ['delete', 'm']], 'unload happens before delete, in that order');
  assert.deepEqual(f.roles.current, { fast: 'other', smart: 'other' }, 'the fast role falls back to the still-configured smart model');
  assert.equal(f.lastLoaded.current, null, 'the deleted model is no longer the no-model-selected default');
});

test('deleting a model that is not loaded skips unload but still deletes and clears roles', async () => {
  const calls = [];
  const f = fixture({
    manager: {
      unload: async (name) => { calls.push(['unload', name]); return { ok: true }; },
      deleteModel: async (name) => { calls.push(['delete', name]); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'm', loaded: false }],
    initialRoles: { fast: 'f', smart: 'm', vision: 'm' },
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true, unloaded: false, rolesCleared: ['smart', 'vision'], presetRemoved: false } });
  assert.deepEqual(calls, [['delete', 'm']], 'an already-unloaded model is never sent an unload call');
  assert.deepEqual(f.roles.current, { fast: 'f', smart: 'f' }, 'smart falls back to fast, and the optional vision role is dropped rather than left dangling');
});

test('deleting a model prefers manager.removeModel (one mutate gate) over separate unload+deleteModel calls, when the manager offers it', async () => {
  const calls = [];
  const f = fixture({
    manager: {
      removeModel: async (name) => { calls.push(['removeModel', name]); return { ok: true, status: 200, unloaded: true }; },
      unload: async (name) => { calls.push(['unload', name]); return { ok: true }; },
      deleteModel: async (name) => { calls.push(['delete', name]); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'm', loaded: true }],
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true, unloaded: true, rolesCleared: [], presetRemoved: false } });
  assert.deepEqual(calls, [['removeModel', 'm']], 'removeModel is called instead of separate unload/deleteModel calls');
});

test('a failed delete through removeModel reports its own unloaded value in the 502 body', async () => {
  const f = fixture({
    manager: { removeModel: async () => ({ ok: false, status: 409, unloaded: true }) },
    modelsInstalled: async () => [{ name: 'm', loaded: true }],
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 502, body: { error: 'delete failed: 409', unloaded: true } });
});

test('deleting a model tolerates the manager reporting "not loaded" on unload and still deletes', async () => {
  const f = fixture({
    manager: {
      unload: async () => ({ ok: false, status: 404 }),
      deleteModel: async () => ({ ok: true, status: 200 }),
    },
    modelsInstalled: async () => [{ name: 'm', loaded: true }],
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true, unloaded: false, rolesCleared: [], presetRemoved: false } });
});

test('deleting an unknown model 404s and never reaches unload or delete', async () => {
  const calls = [];
  const f = fixture({
    manager: {
      unload: async () => { calls.push('unload'); return { ok: true }; },
      deleteModel: async () => { calls.push('delete'); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'other', loaded: false }],
  });
  await f.call('POST', '/api/models/delete', { name: 'gone' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 404, body: { error: 'model not found: gone' } });
  assert.deepEqual(calls, []);
});

test('a system model is still refused before any unload or delete call, on both engine kinds', async () => {
  const llama = fixture({ manager: { unload: async () => ({ ok: true }), deleteModel: async () => ({ ok: true, status: 200 }) } });
  await llama.call('POST', '/api/models/delete', { name: 'laya_multilingual_f16' }, 'admin');
  assert.deepEqual(llama.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });

  const python = fixture({ kind: 'lemonade', manager: { unload: async () => ({ ok: true }), deleteModel: async () => ({ ok: true, status: 200 }) } });
  await python.call('POST', '/api/models/delete', { name: 'laya_multilingual_f16' }, 'admin');
  assert.deepEqual(python.sent.pop(), { status: 400, body: { error: 'System routing model — not deleted', errorId: 'systemModel', service: 'decision' } });
});

test('#336: deleting the configured embedding model (or reranker) 409s before any unload/delete call, on both engine kinds', async () => {
  const calls = [];
  const manager = {
    unload: async () => { calls.push('unload'); return { ok: true }; },
    deleteModel: async () => { calls.push('delete'); return { ok: true, status: 200 }; },
  };
  const llama = fixture({ env: { EMBEDDING_MODEL: 'nomic-embed-text-v1' }, manager, modelsInstalled: async () => [{ name: 'nomic-embed-text-v1', loaded: true }] });
  await llama.call('POST', '/api/models/delete', { name: 'nomic-embed-text-v1' }, 'admin');
  assert.deepEqual(llama.sent.pop(), { status: 409, body: { error: 'A running sidecar (embedding or reranking) depends on this model — not deleted', errorId: 'modelInUse', service: 'embedding' } });
  assert.deepEqual(calls, [], 'never unloaded or deleted');

  // EMBED_MODEL is the fallback name (rag.cjs's own precedence), and a reranker only counts
  // once the feature is actually on.
  const rerank = fixture({
    env: { EMBED_MODEL: 'nomic-embed-text-v1', NOEVIA_FEATURE_RAG_RERANK: '1', RERANK_MODEL: 'qwen3-reranker-0.6b-q8_0' },
    modelsInstalled: async () => [{ name: 'qwen3-reranker-0.6b-q8_0', loaded: false }],
  });
  await rerank.call('POST', '/api/models/delete', { name: 'qwen3-reranker-0.6b-q8_0' }, 'admin');
  assert.deepEqual(rerank.sent.pop(), { status: 409, body: { error: 'A running sidecar (embedding or reranking) depends on this model — not deleted', errorId: 'modelInUse', service: 'reranker' } });

  const rerankOff = fixture({
    env: { RERANK_MODEL: 'qwen3-reranker-0.6b-q8_0' },
    manager: { unload: async () => ({ ok: true }), deleteModel: async () => ({ ok: true, status: 200 }) },
    modelsInstalled: async () => [{ name: 'qwen3-reranker-0.6b-q8_0', loaded: false }],
  });
  await rerankOff.call('POST', '/api/models/delete', { name: 'qwen3-reranker-0.6b-q8_0' }, 'admin');
  assert.equal(rerankOff.sent.pop().status, 200, 'RERANK_MODEL alone (feature off) does not protect it');

  // A neutral id resolving to the embedding model through the llama.cpp router listing is caught too.
  const python = fixture({
    kind: 'lemonade',
    env: { EMBEDDING_MODEL: 'nomic-embed-text-v1' },
    manager,
    modelsInstalled: async () => [{ name: 'nomic-embed-text-v1', loaded: true }],
  });
  await python.call('POST', '/api/models/delete', { name: 'nomic-embed-text-v1' }, 'admin');
  assert.deepEqual(python.sent.pop(), { status: 409, body: { error: 'A running sidecar (embedding or reranking) depends on this model — not deleted', errorId: 'modelInUse', service: 'embedding' } });

  // EMBEDDING_MODEL=default (the .env.example placeholder) protects nothing.
  const placeholder = fixture({
    env: { EMBEDDING_MODEL: 'default' },
    manager: { unload: async () => ({ ok: true }), deleteModel: async () => ({ ok: true, status: 200 }) },
    modelsInstalled: async () => [{ name: 'default', loaded: false }],
  });
  await placeholder.call('POST', '/api/models/delete', { name: 'default' }, 'admin');
  assert.equal(placeholder.sent.pop().status, 200);
});

test('the python model-manager branch (no /models listing check) still unloads, deletes and clears roles', async () => {
  const calls = [];
  const f = fixture({
    kind: 'lemonade',
    manager: {
      unload: async (name) => { calls.push(['unload', name]); return { ok: true }; },
      deleteModel: async (name) => { calls.push(['delete', name]); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'm', loaded: true }],
    initialRoles: { fast: 'm', smart: 'other' },
  });
  await f.call('POST', '/api/models/delete', { name: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true, unloaded: true, rolesCleared: ['fast'], presetRemoved: false } });
  assert.deepEqual(calls, [['unload', 'm'], ['delete', 'm']]);
});

test('the benchmark start proxy refuses non-chat models with 400 and forwards chat-only suites (#206)', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, catalogue: [{ name: 'chat-syn', labels: [] }, { name: 'vec-syn', labels: ['embeddings'] }] });
  for (const alias of ['vec-syn', 'nomic-embed-text-v1', 'qwen3-reranker-0.6b-q8_0', 'laya_multilingual_f16']) {
    await f.call('POST', '/api/model-manager/benchmark/start', { backend: 'b', aliases: ['chat-syn', alias], promptIds: [1], reps: 1 }, 'admin');
    const out = f.sent.pop();
    assert.equal(out.status, 400, alias);
    assert.match(out.body.error, new RegExp(alias.replace(/[.]/g, '\\.')));
  }
  assert.equal(f.fetched.length, 0, 'a refused suite never reaches the model management service');
  await f.call('POST', '/api/model-manager/benchmark/start', { backend: 'b', aliases: ['chat-syn'], promptIds: [1], reps: 1 }, 'admin');
  assert.equal(f.sent.pop().status, 200);
  assert.equal(f.fetched.length, 1);
});

test('GET of the estimate and the suggestion is the Rust front\'s; their other methods keep the admin check and 405 (#2189)', async () => {
  const seen = [];
  const f = fixture({ manager: { estimateMemory: async (m) => { seen.push(m); return { ok: true, status: 200, body: {} }; }, suggestPreset: async (m) => { seen.push(m); return { ok: true, status: 200, body: {} }; } } });
  for (const p of ['/api/models/estimate', '/api/models/preset/suggest']) {
    assert.equal(await f.call('HEAD', p, undefined, 'member', '?model=m'), false);
    await f.call('POST', p, {}, 'member', '?model=m');
    assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'administrator required' } }, p);
    for (const m of ['POST', 'PUT', 'HEAD']) {
      assert.equal(await f.call(m, p, {}, 'admin', '?model=m'), false, `${m} ${p}`);
    }
  }
  assert.deepEqual(seen, [], 'no manager sizing call is left in the route');
});

test('evidence import (#266, #2210) is the Rust front\'s: a POST that reaches this route is not imported', async () => {
  const calls = [];
  const f = fixture({ manager: { importEvidence: async (model, opts) => { calls.push([model, opts]); return { ok: true }; }, evidence: async (model) => ({ status: 200, body: { model } }) } });
  await f.call('POST', '/api/models/evidence/import', { model: 'm' }, 'member');
  assert.deepEqual(f.sent.pop(), { status: 403, body: { error: 'administrator required' } });
  await f.call('GET', '/api/models/evidence/import', { model: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
  await f.call('POST', '/api/models/evidence/import', { model: 'm' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
  assert.deepEqual(calls, [], 'the front does the import, not this route');
});

test('#548: load and unload refuse Laya and the in-use sidecar models with 409 and never reach the engine', async () => {
  const calls = [];
  const f = fixture({ env: { EMBEDDING_MODEL: 'nomic-embed-text-v1', NOEVIA_FEATURE_RAG_RERANK: '1', RERANK_MODEL: 'qwen3-reranker-0.6b-q8_0' },
    manager: { load: async (n) => { calls.push(['load', n]); return { ok: true }; }, unload: async (n) => { calls.push(['unload', n]); return { ok: true }; } } });
  for (const verb of ['load', 'unload']) {
    for (const name of ['laya_multilingual_f16', 'nomic-embed-text-v1', 'qwen3-reranker-0.6b-q8_0']) {
      await f.call('POST', `/api/models/${verb}`, { name }, 'admin');
      const sent = f.sent.pop();
      assert.equal(sent.status, 409, `${verb} ${name}`);
      assert.match(sent.body.error, /not loaded or unloaded here/);
    }
  }
  assert.deepEqual(calls, []);
  await f.call('POST', '/api/models/load', { name: 'chat-7b' }, 'admin');
  assert.equal(f.sent.pop().status, 200, 'an ordinary model still loads');
  await f.call('POST', '/api/models/unload', { name: 'chat-7b' }, 'admin');
  assert.equal(f.sent.pop().status, 200);
  assert.deepEqual(calls, [['load', 'chat-7b'], ['unload', 'chat-7b']]);
});

test('#545: load refuses a preset whose model file is missing with 409, but unload is still allowed', async () => {
  const calls = [];
  const f = fixture({ modelsInstalled: async () => [{ name: 'ghost', missingFile: true, failed: true }, { name: 'ok', loaded: false }],
    manager: { load: async (n) => { calls.push(['load', n]); return { ok: true }; }, unload: async (n) => { calls.push(['unload', n]); return { ok: true }; } } });
  await f.call('POST', '/api/models/load', { name: 'ghost' }, 'admin');
  const sent = f.sent.pop();
  assert.equal(sent.status, 409);
  assert.match(sent.body.error, /not in the models folder/);
  assert.deepEqual(calls, []);
  await f.call('POST', '/api/models/unload', { name: 'ghost' }, 'admin');
  assert.equal(f.sent.pop().status, 200);
  await f.call('POST', '/api/models/load', { name: 'ok' }, 'admin');
  assert.equal(f.sent.pop().status, 200);
});

// #697: the inference memory budget setting, the estimates beside it, and the two proxied paths
// that would otherwise reach the engine or size past the budget.
test('the inference budget is saved by an administrator; its GET is the Rust front\'s', async () => {
  const saved = [];
  const inferenceBudget = { get: () => ({ budgetGib: 12, source: 'deployment', minGib: 2, maxGib: 25 }),
    save: (body, actor) => { if (body.budgetGib > 25) throw Object.assign(Error('Enter a budget from 2 to 25 GiB, in steps of 0.1.'), { status: 400, messageId: 'invalidBudget', minGib: 2, maxGib: 25 }); saved.push([body, actor]); return { budgetGib: body.budgetGib, source: 'admin', minGib: 2, maxGib: 25 }; } };
  const f = fixture({ inferenceBudget });
  await f.call('PUT', '/api/models/inference-budget', { budgetGib: 20 });
  assert.equal(f.sent.pop().status, 403);
  await f.call('PUT', '/api/models/inference-budget', { budgetGib: 20 }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { budgetGib: 20, source: 'admin', minGib: 2, maxGib: 25 } });
  assert.deepEqual(saved, [[{ budgetGib: 20 }, 'u1']]);
  await f.call('PUT', '/api/models/inference-budget', { budgetGib: 40 }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'Enter a budget from 2 to 25 GiB, in steps of 0.1.', errorId: 'invalidBudget', minGib: 2, maxGib: 25 } });
  await f.call('DELETE', '/api/models/inference-budget', undefined, 'admin');
  assert.equal(f.sent.pop().status, 405);
});

// noevia#1863: the idle unload time is an administrator setting.
test('#1863 the idle unload time is read and saved by administrators only', async () => {
  const saved = [];
  const idleUnload = { save: async (body, actor) => { if (body.seconds === 60) throw Object.assign(Error('Choose Never or a time from 5 minutes to 24 hours.'), { status: 400, errorId: 'idleUnloadInvalid', minSeconds: 300, maxSeconds: 86400 }); saved.push([body, actor]); return { seconds: body.seconds, source: 'setting', apply: { state: 'applied' } }; } };
  const f = fixture({ idleUnload });
  for (const [method, body] of [['GET'], ['PUT', { seconds: 3600 }]]) {
    await f.call(method, '/api/models/idle-unload', body);
    assert.equal(f.sent.pop().status, 403, `members cannot ${method}`);
  }
  assert.deepEqual(saved, []);
  await f.call('GET', '/api/models/idle-unload', undefined, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } });
  assert.ok(f.headers.some(([k, v]) => k === 'Cache-Control' && v === 'no-store'));
  await f.call('PUT', '/api/models/idle-unload', { seconds: 3600 }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { seconds: 3600, source: 'setting', apply: { state: 'applied' } } });
  assert.deepEqual(saved, [[{ seconds: 3600 }, 'u1']]);
  await f.call('PUT', '/api/models/idle-unload', { seconds: 60 }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'Choose Never or a time from 5 minutes to 24 hours.', errorId: 'idleUnloadInvalid', minSeconds: 300, maxSeconds: 86400 } });
  await f.call('PUT', '/api/models/idle-unload', '{bad', 'admin');
  assert.equal(f.sent.pop().status, 400);
  await f.call('DELETE', '/api/models/idle-unload', undefined, 'admin');
  assert.equal(f.sent.pop().status, 405);
  const none = fixture();
  await none.call('GET', '/api/models/idle-unload', undefined, 'admin');
  assert.equal(none.sent.pop().status, 404);
});

test('a benchmark of an over-budget model is refused before the model manager loads it', async () => {
  const refusal = { error: 'big needs about 30 GiB to load', code: 'inference_budget', budgetGib: 12 };
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, catalogue: [{ name: 'small' }, { name: 'big' }],
    manager: { loadRefusal: async (m) => (m === 'big' ? refusal : null) } });
  await f.call('POST', '/api/model-manager/benchmark/start', { aliases: ['small', 'big'] }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 409, body: refusal });
  assert.equal(f.fetched.length, 0, 'nothing reached the model manager');
  await f.call('POST', '/api/model-manager/benchmark/start', { aliases: ['small'] }, 'admin');
  assert.equal(f.fetched.length, 1);
});

test('the model manager autoconfig is sized against the budget set by the server, not the browser', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { sizingBudgetGib: () => 14 } });
  await f.call('GET', '/api/model-manager/sections/chat-syn/autoconfig', undefined, 'admin', '?sessions=1&budget_gib=999');
  assert.equal(f.fetched[0].url, 'http://loader/api/v1/sections/chat-syn/autoconfig?sessions=1&budget_gib=14');
  await f.call('GET', '/api/model-manager/sections/chat-syn', undefined, 'admin', '?x=1');
  assert.equal(f.fetched[1].url, 'http://loader/api/v1/sections/chat-syn?x=1', 'other paths pass through unchanged');
  const none = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { sizingBudgetGib: () => 0 } });
  await none.call('GET', '/api/model-manager/sections/chat-syn/autoconfig', undefined, 'admin', '?budget_gib=999');
  assert.equal(none.fetched[0].url, 'http://loader/api/v1/sections/chat-syn/autoconfig', 'a client figure is never forwarded');
});

test('#697: a model manager section save that would exceed the budget is refused before it is forwarded', async () => {
  const seen = [];
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' },
    manager: { presetRefusal: async (name, options) => { seen.push([name, options]); return options['ctx-size'] === '262144' ? { error: 'Not saved: too big', code: 'inference_budget', budgetGib: 12 } : null; } } });
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { 'ctx-size': '262144', 'cache-type-k': '', jinja: 'true' }, extras: 'LLAMA_ARG_CACHE_RAM = 512\n# note' }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 409, body: { error: 'Not saved: too big', code: 'inference_budget', budgetGib: 12 } });
  assert.equal(f.fetched.length, 0);
  assert.deepEqual(seen[0], ['chat-syn', { 'ctx-size': '262144', jinja: 'true', LLAMA_ARG_CACHE_RAM: '512' }], 'values and extras, empty values dropped');
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { 'ctx-size': '8192' } }, 'admin');
  assert.equal(f.fetched.length, 1, 'a fitting save is forwarded');
});

test('#873: the throughput sweep checks every model against the budget and holds the gate while it runs', async () => {
  const { createMaintenanceGate } = require('../inference-maintenance.cjs');
  const { SWEEP_BUSY_ERROR } = require('../benchmark-sweep-guard.cjs');
  const gate = createMaintenanceGate();
  const refusal = { error: 'big needs about 30 GiB to load', code: 'inference_budget', budgetGib: 16 };
  const timers = []; let progress = { active: true }, sweepReply = { ok: true, status: 200, body: { job: { active: true } } };
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' },
    manager: { loadRefusal: async (m) => (m === 'big' ? refusal : null), holdMaintenance: (reason) => gate.hold(reason) },
    fetchReply: (url) => (url.endsWith('/benchmark/progress') ? { ok: true, status: 200, body: { job: progress } } : sweepReply),
    sweepGuardOptions: { setTimer: (fn) => { timers.push(fn); return { unref() {} }; }, clearTimer: () => {} } });
  assert.equal(await f.ready, false, 'no sweep was running at start');
  assert.equal(gate.held(), false); f.fetched.length = 0;
  const sweep = (aliases) => f.call('POST', '/api/model-manager/benchmark/sweep', { backend: 'b', aliases, nPrompt: 512, nGen: 128, depths: '0', reps: 1 }, 'admin');
  // An over-budget model is refused like a load, whichever position it has.
  await sweep(['small', 'big']);
  assert.deepEqual(f.sent.pop(), { status: 409, body: refusal });
  assert.equal(f.fetched.length, 0); assert.equal(gate.held(), false);
  // Not while requests are in flight: the UI shows this message.
  const chat = gate.enter();
  await sweep(['small']);
  assert.deepEqual(f.sent.pop(), { status: 409, body: { error: SWEEP_BUSY_ERROR } });
  assert.equal(f.fetched.length, 0); chat();
  // A refused start releases the gate at once.
  sweepReply = { ok: false, status: 409, body: { detail: 'a benchmark is already running' } };
  await sweep(['small']);
  assert.deepEqual(f.sent.pop(), { status: 409, body: { error: 'a benchmark is already running' } });
  assert.equal(gate.held(), false); assert.equal(timers.length, 0);
  // An accepted sweep pauses chat until the model manager reports it is over.
  sweepReply = { ok: true, status: 200, body: { job: { active: true } } };
  await sweep(['small', 'other']);
  assert.equal(f.sent.pop().status, 200);
  assert.equal(gate.held(), true);
  assert.throws(() => gate.enter(), (e) => e.status === 503 && /throughput sweep/.test(e.message));
  await timers.shift()();
  assert.equal(gate.held(), true, 'still running');
  assert.ok(f.fetched.at(-1).url.endsWith('/api/v1/benchmark/progress'));
  progress = { active: false, status: 'done' };
  await timers.shift()();
  assert.equal(gate.held(), false); assert.equal(timers.length, 0);
  gate.enter()();
  // A lost reply may hide a started sweep: the gate stays until progress says otherwise.
  sweepReply = null; progress = { active: true };
  await sweep(['small']);
  assert.equal(f.sent.pop().status, 502);
  assert.equal(gate.held(), true);
  progress = { active: false };
  await timers.shift()();
  assert.equal(gate.held(), false);
});

test('#873: a sweep still running after a web restart takes the gate back at start', async () => {
  const { createMaintenanceGate } = require('../inference-maintenance.cjs');
  const timers = [];
  const make = (job, gate = createMaintenanceGate()) => {
    let current = job;
    const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { holdMaintenance: (reason, options) => gate.hold(reason, options), maintenanceBarrier: reason=>gate.barrier(reason,{recovery:true}) },
      fetchReply: (url) => (url.endsWith('/benchmark/progress') ? { ok: true, status: 200, body: { job: current } } : { ok: true, status: 200, body: {} }),
      sweepGuardOptions: { setTimer: (fn) => { timers.push(fn); return { unref() {} }; }, clearTimer: () => {} } });
    return { f, gate, finish: () => { current = { active: false, unit: 'models' }; } };
  };
  const running = make({ active: true, status: 'running', unit: 'models', total: 3, done: 1 });
  assert.equal(await running.f.ready, true);
  assert.equal(running.gate.held(), true);
  assert.throws(() => running.gate.enter(), (e) => e.status === 503 && /throughput sweep/.test(e.message));
  assert.ok(running.f.fetched[0].url.endsWith('/api/v1/benchmark/progress'));
  running.finish(); await timers.shift()();
  assert.equal(running.gate.held(), false);
  // A prompt-suite run (counted in requests) or an idle manager leaves the gate alone.
  const suite = make({ active: true, status: 'running', unit: 'requests', total: 9 });
  assert.equal(await suite.f.ready, false); assert.equal(suite.gate.held(), false);
  const idle = make({ active: false, unit: 'models' });
  assert.equal(await idle.f.ready, false); assert.equal(idle.gate.held(), false);
  // A gate already held (requests in flight cannot be at startup, but a calibration can) is not fought over.
  const busyGate = createMaintenanceGate(); const release = busyGate.hold('calibrating');
  const busy = make({ active: true, unit: 'models', total: 1 }, busyGate);
  await new Promise(setImmediate); release();
  timers.shift()();
  assert.equal(await busy.f.ready, true, 'known sweep is adopted after the earlier writer settles');
  busy.finish();await timers.shift()();
  assert.equal(timers.length, 0);
});

test('#1158: an invalid size on a model manager section save is a 400 with its code, not a 409 revision conflict', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' },
    manager: { presetRefusal: async (name, options) => options['ctx-size'] === '-1'
      ? { error: 'Not saved: ctx-size must be a whole number (0 for the native context) (got "-1").', code: 'invalid_size' } : null } });
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { 'ctx-size': '-1' } }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 400, body: { error: 'Not saved: ctx-size must be a whole number (0 for the native context) (got "-1").', code: 'invalid_size' } });
  assert.equal(f.fetched.length, 0, 'nothing is forwarded to the model manager');
});

test('#1233: a model section save with a non-string model path is refused with 400 and never forwarded', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { presetRefusal: async () => null } });
  for (const bad of [123, { a: 1 }, ['x'], true]) {
    await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { model: bad } }, 'admin');
    const last = f.sent.pop();
    assert.equal(last.status, 400, JSON.stringify(bad)); assert.equal(last.body.code, 'invalid_path');
  }
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { mmproj: 5 } }, 'admin');
  assert.equal(f.sent.pop().status, 400);
  assert.equal(f.fetched.length, 0);
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { model: '/models/x.gguf' } }, 'admin');
  assert.equal(f.fetched.length, 1, 'a string path still goes through');
});

test('#1235: aliases of the model path options (m, mm, md, LLAMA_ARG_*) with a non-string value are refused with 400 invalid_path', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { presetRefusal: async () => null } });
  const keys = { m: 'model', LLAMA_ARG_MODEL: 'model', '-m': 'model', mm: 'mmproj', LLAMA_ARG_MMPROJ: 'mmproj', md: 'model-draft', LLAMA_ARG_MODEL_DRAFT: 'model-draft', '--model-draft': 'model-draft' };
  for (const [alias, canonical] of Object.entries(keys)) {
    for (const bad of [123, { a: 1 }, ['x'], true]) {
      await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { [alias]: bad } }, 'admin');
      const last = f.sent.pop();
      assert.equal(last.status, 400, `${alias} ${JSON.stringify(bad)}`); assert.equal(last.body.code, 'invalid_path');
      assert.match(last.body.error, new RegExp(canonical));
    }
  }
  assert.equal(f.fetched.length, 0, 'nothing is forwarded');
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { m: '/models/x.gguf', LLAMA_ARG_MMPROJ: '/models/p.gguf' } }, 'admin');
  assert.equal(f.fetched.length, 1, 'string aliases still go through');
});

test('#1249: a null or blank model path is refused (400 invalid_path) under every alias; mmproj and model-draft can still be cleared', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: { presetRefusal: async () => null } });
  for (const alias of ['model', 'm', 'LLAMA_ARG_MODEL', '-m', '--model']) {
    for (const bad of [null, '', '   ']) {
      await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { [alias]: bad } }, 'admin');
      const last = f.sent.pop();
      assert.equal(last.status, 400, `${alias} ${JSON.stringify(bad)}`); assert.equal(last.body.code, 'invalid_path');
    }
  }
  assert.equal(f.fetched.length, 0, 'nothing is forwarded');
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { baseRevision: 'r', values: { mmproj: '', mm: null, 'model-draft': null, md: '' } }, 'admin');
  assert.equal(f.fetched.length, 1, 'clearing mmproj / model-draft still goes through');
});

test('#1071: GET /api/stats is the Rust front\'s, so Node always refuses it before any engine read and answers no other method', async () => {
  const reads = [];
  const count = (name, value) => async () => { reads.push(name); return value; };
  const manager = {
    stats: count('stats', { ok: true, body: { scope: 'engine', tokens_per_second: 9, mtp: [] } }),
    systemStats: count('systemStats', { ok: true, body: { cpu_percent: 1 } }),
    health: count('health', { ok: true, body: { all_models_loaded: [] } }),
    metrics: count('metrics', { ok: false }),
    listModels: count('listModels', { ok: true, body: { data: [] } }),
  };
  for (const env of [{}, { NOEVIA_RUST_STATS: '0' }, { NOEVIA_FRONT: 'rust', NOEVIA_RUST_AUTH: '1', NOEVIA_RUST_STATS: '1', NOEVIA_RUST_STATS_CONFIRMED: '1' }]) {
    const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader', ...env }, manager });
    for (const role of ['member', 'admin']) {
      await f.call('GET', '/api/stats', undefined, role);
      assert.deepEqual(f.sent.pop(), { status: 503, body: STATS_REFUSAL }, JSON.stringify(env));
    }
    for (const method of ['POST', 'HEAD', 'PUT']) {
      await f.call(method, '/api/stats', undefined, 'admin');
      assert.deepEqual(f.sent.pop(), { status: 405, body: { error: 'Method not allowed' } }, method);
    }
  }
  assert.deepEqual(reads, [], 'Node reads nothing from the engine for /api/stats');
  // A role save still drops the model reads Node keeps (the stats share left with the GET).
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager });
  await f.call('PUT', '/api/auto-roles', { fast: 'm', smart: 'm' }, 'admin');
  assert.equal(f.sent.pop().status, 503);
});




// #1849/#1855 (the machine models and the served-catalogue filter of GET /api/auto-roles) are published for the Rust front:
// rust-auto-roles.test.cjs (autoRolesState) here, noevia-rs tests/auto_roles.rs for the answer.

test('a model or role write drops the shared reads before it and again once its answer is out, so the front\'s snapshot is rebuilt after the write (#2190 review L2)', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  await f.call('PUT', '/api/auto-roles', { fast: 'm', smart: 'm' }, 'admin');
  assert.equal(f.invalidations.length, 2, 'dropped before and after the operation');
  f.response().emit('finish');
  assert.equal(f.invalidations.length, 2, 'dropped again when the answer is out');
  f.response().emit('close');
  f.response().emit('finish');
  assert.equal(f.invalidations.length, 2, 'once, whichever of finish and close comes first');
  // A client that left first is the same write: close alone drops them again.
  await f.call('PUT', '/api/auto-roles', { fast: 'm', smart: 'm' }, 'admin');
  assert.equal(f.invalidations.length, 4);
  f.response().emit('close');
  assert.equal(f.invalidations.length, 4);
  // Reads never register the second drop.
  await f.call('HEAD', '/api/models/downloads');
  assert.equal(f.invalidations.length, 4);
  f.response().emit('finish');
  f.response().emit('close');
  assert.equal(f.invalidations.length, 4, 'a read changes nothing');
});

test('#2276 manager preset writers acquire a hold before forwarding; reads stay available', async () => {
  const calls = [];
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: {
    writePresets: async () => { calls.push('hold'); throw Object.assign(Error('busy'), { status: 409, holdRefused: true }); },
  } });
  for (const [method, rest] of [['PUT','models-ini'], ['PUT','idle-unload'], ['PUT','sections/chat-syn'], ['DELETE','sections/chat-syn'], ['POST','sections/chat-syn/rename'], ['POST','sections/chat-syn/safe-defaults']]) {
    await f.call(method, '/api/model-manager/'+rest, { values: {} }, 'admin');
    assert.equal(f.sent.at(-1).status, 409, rest);
    assert.equal(f.sent.at(-1).body.errorId, 'modelsBusy', rest);
    assert.equal(f.sent.at(-1).body.code, 'modelsBusy', 'busy is not a stale revision');
  }
  assert.equal(calls.length, 6);
  assert.deepEqual(f.fetched, [], 'a refused hold never writes');
  await f.call('GET', '/api/model-manager/sections/chat-syn', undefined, 'admin');
  assert.equal(f.sent.at(-1).status, 200);
  assert.equal(calls.length, 6, 'read does not acquire a hold');
});

test('#2276 manager writes retain the hold through the reload and release it on service failure', async () => {
  const steps = []; let held = false, ok = true;
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: {
    writePresets: async (write, reloadIf) => {
      steps.push('hold'); held = true;
      try { const written = await write(); if (reloadIf(written)) steps.push('reload'); return { written, reload: { ok: true } }; }
      finally { steps.push('release'); held = false; }
    },
  }, fetchReply: async () => { assert.equal(held, true); steps.push('write'); return { ok, status: ok ? 200 : 503, body: ok ? { revision: 'new' } : { error: 'unavailable' } }; } });
  await f.call('PUT', '/api/model-manager/sections/chat-syn', { values: {} }, 'admin');
  assert.deepEqual(steps, ['hold','write','reload','release']);
  assert.deepEqual(f.sent.at(-1), { status: 200, body: { revision: 'new' } });
  steps.length = 0; ok = false;
  await f.call('POST', '/api/model-manager/sections/chat-syn/safe-defaults', {}, 'admin');
  assert.deepEqual(steps, ['hold','write','release']);
  assert.equal(f.sent.at(-1).status, 503);
  assert.equal(held, false);
});

 test('#2276 encoded separators and dot segments cannot evade preset writer guards', async () => {
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: {
    writePresets: async () => { throw Error('invalid path must be refused first'); },
  } });
  for (const rest of ['sections/x/%2e%2e/y','sections/%2E/y','sections%2Fchat-syn%2Fsafe-defaults','sections/x%5cy','sections/%ZZ']) {
    await f.call('PUT', '/api/model-manager/'+rest, { values: {} }, 'admin');
    assert.equal(f.sent.at(-1).status, 400, rest);
  }
  assert.deepEqual(f.fetched, []);
});

 test('#2278 encoded section prefixes obey identity and budget guards before forwarding', async () => {
  const system = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  await system.call('DELETE', '/api/model-manager/%73ections/laya_multilingual_f16', undefined, 'admin');
  assert.equal(system.sent.at(-1).status, 400);
  assert.equal(system.sent.at(-1).body.errorId, 'systemModel');
  assert.deepEqual(system.fetched, []);
  const calls = [];
  const budget = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: {
    presetRefusal: async (name, options) => { calls.push({ name, options }); return { error: 'too large', code: 'overBudget' }; },
  } });
  await budget.call('PUT', '/api/model-manager/%73ections/chat%20name', { values: { 'ctx-size': '262144' } }, 'admin');
  assert.equal(budget.sent.at(-1).status, 409);
  assert.deepEqual(calls, [{ name: 'chat name', options: { 'ctx-size': '262144' } }]);
  assert.deepEqual(budget.fetched, []);
});

 test('#2278 canonical guard matching preserves encoded section names on the upstream URL', async () => {
  const calls = [];
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' }, manager: {
    presetRefusal: async name => { calls.push(name); return null; },
  } });
  await f.call('PUT', '/api/model-manager/%73ections/chat%25name', { values: {} }, 'admin');
  assert.equal(f.sent.at(-1).status, 200);
  assert.deepEqual(calls, ['chat%name']);
  assert.equal(f.fetched[0].url, 'http://loader/api/v1/%73ections/chat%25name');
});

test('native embedding protection missing or stale refuses all delete entrypoints before mutation', async t => {
  const mod = require('../embedding-service.cjs');
  const prior = mod.current();
  t.after(() => mod.install(prior));
  mod.install({ protectionKnown: () => false, managed: () => false });
  const f = fixture({ env: { MODEL_LOADER_URL: 'http://loader' } });
  for (const [method, route, body] of [
    ['POST', '/api/models/delete', { name: 'synthetic' }],
    ['POST', '/api/model-manager/models/delete', { models: ['synthetic'] }],
    ['DELETE', '/api/model-manager/sections/synthetic'],
  ]) {
    await f.call(method, route, body, 'admin');
    assert.equal(f.sent.pop().status, 409, route);
  }
  assert.equal(f.fetched.length, 0);
});

test('#2298 stable saved reranker is protected beside the deployment seed in public model actions', async () => {
  const settings = require('../fixtures/rerank-settings-reference.cjs');
  const prior = settings.current();
  const env = { NOEVIA_FEATURE_RAG_RERANK: 'true', RERANK_BACKEND: 'llamacpp', RERANK_BASE_URL: 'http://synthetic-rerank', RERANK_MODEL: 'rerank-seed-a', MODEL_LOADER_URL: 'http://synthetic-loader' };
  const store = new Map([[settings.KEY, JSON.stringify({ enabled: true, choice: 'llamacpp:rerank-current-b' })]]);
  settings.install(settings.createRerankSettings({ store, env }));
  let operations = 0;
  const forbidden = async () => { operations++; throw Error('unexpected model operation'); };
  try {
    for (const name of ['rerank-seed-a', 'rerank-current-b']) {
      const f = fixture({ env, manager: { load: forbidden, unload: forbidden, deleteModel: forbidden, request: forbidden } });
      for (const action of ['load', 'unload', 'delete']) {
        await f.call('POST', `/api/models/${action}`, { name }, 'admin');
        assert.equal(f.sent.at(-1)?.status, 409, `${action} must protect ${name}`);
        if (action === 'delete') assert.equal(f.sent.at(-1).body.service, 'reranker');
      }
      f.scan.set('models', { at: Date.now(), body: { models: [{ key: 'synthetic.gguf', modelId: name, sections: [name] }] } });
      await f.call('DELETE', '/api/model-manager/sections/' + name, undefined, 'admin');
      assert.equal(f.sent.at(-1)?.status, 409, 'section deletion must protect ' + name);
      await f.call('POST', '/api/model-manager/models/delete', { models: ['synthetic.gguf'] }, 'admin');
      assert.equal(f.sent.at(-1)?.status, 409, 'folder deletion must protect ' + name);
      assert.equal(f.fetched.length, 0, 'refusal must precede loader calls');
    }
    assert.equal(operations, 0);
  } finally { settings.install(prior); }
});


test('#2298 unreadable current reranker state refuses unsafe public actions before operations', async () => {
  const settings = require('../fixtures/rerank-settings-reference.cjs');
  const prior = settings.current();
  const env = { MODEL_LOADER_URL: 'http://synthetic-loader' };
  let operations = 0;
  const forbidden = async () => { operations++; throw Error('unexpected operation'); };
  const { errorResponse } = require('../http.cjs');
  try {
    for (const current of [
      {}, { effectiveEnv() { throw Error('private provider details'); } },
      { effectiveEnv: () => null }, { effectiveEnv: () => [] },
      { effectiveEnv: () => ({ NOEVIA_FEATURE_RAG_RERANK: {}, RERANK_MODEL: 'm' }) },
      { effectiveEnv: () => ({ NOEVIA_FEATURE_RAG_RERANK: true, RERANK_MODEL: {} }) },
    ]) {
      settings.install(current);
      const f = fixture({ env, manager: { load: forbidden, unload: forbidden, deleteModel: forbidden, request: forbidden } });
      f.scan.set('models', { at: Date.now(), body: { models: [{ key: 'synthetic.gguf', modelId: 'm', sections: ['m'] }] } });
      for (const [method, path, body] of [
        ['POST', '/api/models/load', { name: 'm' }],
        ['POST', '/api/models/unload', { name: 'm' }],
        ['POST', '/api/models/delete', { name: 'm' }],
        ['DELETE', '/api/model-manager/sections/m'],
        ['POST', '/api/model-manager/models/delete', { models: ['synthetic.gguf'] }],
      ]) {
        // Public /api/models writes drop the scan; restore the synthetic known row for the proxy.
        f.scan.set('models', { at: Date.now(), body: { models: [{ key: 'synthetic.gguf', modelId: 'm', sections: ['m'] }] } });
        await assert.rejects(f.call(method, path, body, 'admin'), (error) => {
          assert.deepEqual(errorResponse(error), { status: 503, body: { error: 'Internal error' } });
          return true;
        });
      }
      assert.equal(f.fetched.length, 0);
    }
    assert.equal(operations, 0);
  } finally { settings.install(prior); }
});
test('download GET pairs an exact refusal with bounded trusted adapter facts', async () => {
  const { refuseOwned } = require('../rust-model-downloads-read.cjs');
  const { createModelDownloadsFacts, PATH } = require('../rust-model-downloads-read-facts.cjs');
  const sent = [];
  const json = (_res, status, body) => sent.push({ status, body });
  const ctx = { parseRequestUrl: req => new URL(req.url, 'http://localhost'), json };
  assert.equal(refuseOwned({ method: 'HEAD', url: '/api/models/downloads' }, {}, ctx), false);
  assert.equal(refuseOwned({ method: 'GET', url: '/api/models/downloads/' }, {}, ctx), false);
  assert.equal(refuseOwned({ method: 'GET', url: '/api/models/downloads?x=1' }, {}, ctx), true);
  assert.equal(sent.pop().status, 503);

  let polls = 0;
  let body = {
    jobs: [{ id: 0, job_id: 'j', percent: Infinity, progress: 0.9, private: 'hidden' }, null, 'text'],
    downloads: [{ id: 'unchosen' }],
  };
  const manager = {
    enabled: true,
    async downloads() {
      polls++;
      return { ok: true, body };
    },
  };
  const bridge = createModelDownloadsFacts({ secret: 'secret', json, manager: () => manager });
  const request = {
    method: 'POST', url: PATH, socket: { remoteAddress: '127.0.0.1' },
    headers: { 'x-noevia-store-token': 'secret' },
  };
  for (const untrusted of [
    { ...request, method: 'GET' },
    { ...request, socket: { remoteAddress: '192.0.2.1' } },
    { ...request, headers: {} },
    { ...request, headers: { ...request.headers, 'x-forwarded-for': '' } },
    { ...request, headers: { ...request.headers, 'x-noevia-client-ip': '' } },
  ]) {
    assert.equal(await bridge(untrusted, {}), true);
    assert.equal(sent.pop().status, 404);
  }
  assert.equal(polls, 0);
  const facts = async (value) => {
    body = value;
    assert.equal(await bridge(request, {}), true);
    return sent.pop();
  };
  assert.deepEqual(await facts(body), { status: 200, body: { kind: 'listing', rows: [
    { fields: { job_id: 'j' }, infinite: ['percent'] }, null, { fields: {} },
  ] } });
  assert.equal(polls, 1);
  // The old route's choice, exactly: an array body, else jobs || downloads || [].
  assert.deepEqual((await facts([{ id: 'direct' }])).body, { kind: 'listing', rows: [{ fields: { id: 'direct' } }] });
  assert.deepEqual((await facts({ jobs: 0, downloads: [{ id: 'fallback' }] })).body,
    { kind: 'listing', rows: [{ fields: { id: 'fallback' } }] });
  assert.deepEqual((await facts({ jobs: [], downloads: true })).body, { kind: 'listing', rows: [] });
  for (const empty of [null, 'text', 7, {}]) assert.deepEqual((await facts(empty)).body, { kind: 'listing', rows: [] });
  for (const unmappable of [{ jobs: true }, { jobs: 'x' }, { downloads: { 0: {} } }]) {
    assert.deepEqual((await facts(unmappable)).body, { kind: 'fault' });
  }
  // An unchosen alternative is never expanded, however large; a chosen one is never capped.
  const huge = 'x'.repeat(17 * 1024 * 1024);
  assert.deepEqual((await facts({ jobs: [{ id: 'small' }], downloads: [{ id: huge }] })).body,
    { kind: 'listing', rows: [{ fields: { id: 'small' } }] });
  const chosen = (await facts({ jobs: [{ id: huge, model: 'm' }] })).body;
  assert.equal(chosen.kind, 'listing');
  assert.equal(chosen.rows[0].fields.id, huge);
  assert.equal(chosen.rows[0].fields.model, 'm');
  // The old public expression never touches the ignored fallback, even when
  // JSON.parse accepts nesting that JSON.stringify cannot traverse.
  const deep = JSON.parse('['.repeat(10000) + '0' + ']'.repeat(10000));
  const ignoredBody = { jobs: [{ id: 'small', job_id: deep, model_name: 'm', model: deep, status: 'done', state: deep, percent: 25, progress: deep }] };
  const ignored = await facts(ignoredBody);
  assert.deepEqual(ignored.body, { kind: 'listing', rows: [{ fields: { id: 'small', model_name: 'm', status: 'done', percent: 25 } }] });
  assert.doesNotThrow(() => JSON.stringify(ignored.body));
  const legacy = fixture({ manager: { downloads: async () => ({ ok: true, body: ignoredBody }) } });
  assert.equal(await legacy.call('HEAD', '/api/models/downloads'), false);
  assert.equal(legacy.sent.length, 0);
  const unicode = String.fromCodePoint(0x10f800, 0x10ffff);
  assert.equal((await facts([{ id: unicode }])).body.rows[0].fields.id, unicode);
  const selectedDeep = JSON.parse('['.repeat(200) + '0' + ']'.repeat(200));
  assert.equal((await facts([{ id: selectedDeep }])).body.rows[0].fields.id, selectedDeep);
  const selectedBody = [{ id: unicode, model: selectedDeep }];
  const legacySelected = fixture({ manager: { downloads: async () => ({ ok: true, body: selectedBody }) } });
  assert.equal(await legacySelected.call('HEAD', '/api/models/downloads'), false);
  assert.equal(legacySelected.sent.length, 0);
  assert.equal(JSON.stringify((await facts(selectedBody)).body.rows[0].fields),
    JSON.stringify({ id: unicode, model: selectedDeep }));
  const polled = polls;
  manager.downloads = async () => { polls++; return { ok: false, status: 500 }; };
  assert.deepEqual((await facts(null)).body, { kind: 'failed' });
  manager.downloads = async () => { polls++; throw Error('Invalid router download listing'); };
  assert.deepEqual((await facts(null)).body, { kind: 'fault' });
  assert.equal(polls, polled + 2, 'one engine poll per facts call');
  manager.enabled = false;
  assert.deepEqual((await facts(null)).body, { kind: 'disabled' });
  assert.equal(polls, polled + 2);
});

test('PUT /api/model-manager/sections/:name with real LlamaCppManager accepts placement levers (threads, n-cpu-moe, tensor-split, main-gpu, split-mode)', async (t) => {
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const dav = require('../dav-parse-wasm.cjs');
  const wasmFile = process.env.DAV_PARSE_WASM || dav.DEFAULT_WASM;
  if (!fs.existsSync(wasmFile) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
    t.skip('dav-parse.wasm not built');
    return;
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'models-route-placement-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const presetPath = path.join(dir, 'models.ini');
  fs.writeFileSync(presetPath, 'version = 1\n[*]\nbatch-size = 2048\n[chat-syn]\nmodel = /models/chat-syn.gguf\nthreads = 16\n');
  const { createLlamaCppManager } = require('../llamacpp-manager.cjs');
  const realManager = createLlamaCppManager({
    baseUrl: 'http://synthetic',
    presetPath,
    fetchJson: async () => ({ ok: true, status: 200, body: { data: [] } }),
  });
  const f = fixture({
    env: { MODEL_LOADER_URL: 'http://loader' },
    manager: { presetRefusal: realManager.presetRefusal },
  });
  await f.call(
    'PUT',
    '/api/model-manager/sections/chat-syn',
    {
      baseRevision: 'r',
      values: {
        'ctx-size': '8192',
        threads: '16',
        'n-cpu-moe': '13',
        'tensor-split': '49,33',
        'main-gpu': '1',
        'split-mode': 'layer',
      },
      extras: 't = 8\nLLAMA_ARG_N_CPU_MOE = 12\n# comment',
    },
    'admin',
  );
  const reply = f.sent.pop();
  assert.equal(reply.status, 200, `section save with placement levers must not 400 invalid_size: ${JSON.stringify(reply)}`);
  assert.equal(f.fetched.length, 1, 'save must be forwarded to model-manager upstream');
  assert.equal(f.fetched[0].url, 'http://loader/api/v1/sections/chat-syn');
});

test('A97 M7: POST /api/models/unload and /api/models/delete respect opt-in NOEVIA_PINNED_BRAIN_MODEL', async () => {
  // 1. Unset env: exact baseline behavior (unload & delete proceed unchanged).
  const baselineCalls = [];
  const unset = fixture({
    manager: {
      unload: async (...args) => { baselineCalls.push(['unload', ...args]); return { ok: true }; },
      unloadAnyway: async (...args) => { baselineCalls.push(['unloadAnyway', ...args]); return { ok: true }; },
      deleteModel: async (name) => { baselineCalls.push(['delete', name]); return { ok: true, status: 200 }; },
    },
    modelsInstalled: async () => [{ name: 'synthetic-brain', loaded: true }],
  });
  await unset.call('POST', '/api/models/unload', { name: 'synthetic-brain' }, 'admin');
  assert.deepEqual(unset.sent.pop(), { status: 200, body: { ok: true } });
  await unset.call('POST', '/api/models/delete', { name: 'synthetic-brain' }, 'admin');
  assert.equal(unset.sent.pop().status, 200);
  assert.deepEqual(baselineCalls, [
    ['unload', 'synthetic-brain'],
    ['unload', 'synthetic-brain'],
    ['delete', 'synthetic-brain'],
  ]);

  // 2. Pinned env set (trimmed): unload refuses 409 pinned_model_protected unless allowPinnedUnload: true.
  const pinnedCalls = [];
  const pinned = fixture({
    env: { NOEVIA_PINNED_BRAIN_MODEL: '  synthetic-brain  ', MODEL_LOADER_URL: 'http://loader' },
    manager: {
      load: async (name) => { pinnedCalls.push(['load', name]); return { ok: true }; },
      unload: async (...args) => { pinnedCalls.push(['unload', ...args]); return { ok: true }; },
      unloadAnyway: async (...args) => { pinnedCalls.push(['unloadAnyway', ...args]); return { ok: true }; },
      deleteModel: async (name) => { pinnedCalls.push(['delete', name]); return { ok: true, status: 200 }; },
      removeModel: async (name) => { pinnedCalls.push(['removeModel', name]); return { ok: true, status: 200, unloaded: true }; },
    },
    modelsInstalled: async () => [
      { name: 'synthetic-brain', loaded: true },
      { name: 'synthetic-other', loaded: true },
    ],
  });

  // Unload without allowPinnedUnload (plain, false, non-boolean string, or force:true) -> 409 pinned_model_protected.
  for (const payload of [
    { name: 'synthetic-brain' },
    { name: 'synthetic-brain', allowPinnedUnload: false },
    { name: 'synthetic-brain', allowPinnedUnload: 'true' },
    { name: 'synthetic-brain', force: true },
  ]) {
    await pinned.call('POST', '/api/models/unload', payload, 'admin');
    const r = pinned.sent.pop();
    assert.equal(r.status, 409);
    assert.equal(r.body.code, 'pinned_model_protected');
    assert.equal(r.body.retryable, false);
  }
  assert.deepEqual(pinnedCalls, [], 'refused pinned unloads must never call manager');

  // Loading the pinned brain stays allowed.
  await pinned.call('POST', '/api/models/load', { name: 'synthetic-brain' }, 'admin');
  assert.deepEqual(pinned.sent.pop(), { status: 200, body: { ok: true } });

  // Unload of a non-pinned model stays allowed with exact baseline arity.
  await pinned.call('POST', '/api/models/unload', { name: 'synthetic-other' }, 'admin');
  assert.deepEqual(pinned.sent.pop(), { status: 200, body: { ok: true } });

  // Unload of pinned brain with explicit allowPinnedUnload: true succeeds and forwards opt-in flag.
  await pinned.call('POST', '/api/models/unload', { name: 'synthetic-brain', allowPinnedUnload: true }, 'admin');
  assert.deepEqual(pinned.sent.pop(), { status: 200, body: { ok: true } });
  await pinned.call('POST', '/api/models/unload', { name: 'synthetic-brain', force: true, allowPinnedUnload: true }, 'admin');
  assert.deepEqual(pinned.sent.pop(), { status: 200, body: { ok: true, forced: true } });

  // Delete of pinned brain is ALWAYS refused 409 pinned_model_protected (even with allowPinnedUnload: true).
  for (const payload of [
    { name: 'synthetic-brain' },
    { name: 'synthetic-brain', allowPinnedUnload: true },
  ]) {
    await pinned.call('POST', '/api/models/delete', payload, 'admin');
    const r = pinned.sent.pop();
    assert.equal(r.status, 409);
    assert.equal(r.body.code, 'pinned_model_protected');
    assert.equal(r.body.retryable, false);
  }

  // Model-manager folder-scan delete & section delete proxies also refuse the pinned brain with 409.
  pinned.scan.set('models', { at: Date.now(), body: { models: [
    { key: 'k-brain', modelId: 'synthetic-brain', sections: ['synthetic-brain'] },
  ] } });
  await pinned.call('POST', '/api/model-manager/models/delete', { models: ['k-brain'] }, 'admin');
  assert.equal(pinned.sent.at(-1).status, 409);
  assert.equal(pinned.sent.pop().body.code, 'pinned_model_protected');
  assert.equal(pinned.fetched.length, 0);

  await pinned.call('DELETE', '/api/model-manager/sections/synthetic-brain', undefined, 'admin');
  assert.equal(pinned.sent.at(-1).status, 409);
  assert.equal(pinned.sent.pop().body.code, 'pinned_model_protected');
  assert.equal(pinned.fetched.length, 0);

  // Non-pinned delete still succeeds.
  await pinned.call('POST', '/api/models/delete', { name: 'synthetic-other' }, 'admin');
  assert.equal(pinned.sent.pop().status, 200);

  assert.deepEqual(pinnedCalls, [
    ['load', 'synthetic-brain'],
    ['unload', 'synthetic-other'],
    ['unload', 'synthetic-brain', { allowPinnedUnload: true }],
    ['unloadAnyway', 'synthetic-brain', { allowPinnedUnload: true }],
    ['removeModel', 'synthetic-other'],
  ]);
});

test('A97 R1 fixes (F2, F3, F5): router-alias matching, shared-GGUF protection, section rename/cold-cache, and prune-missing exemption', async () => {
  // 1. Router-alias unload & delete + shared-GGUF delete protection (F2).
  const calls = [];
  const f = fixture({
    env: { NOEVIA_PINNED_BRAIN_MODEL: 'synthetic-brain', MODEL_LOADER_URL: 'http://loader' },
    manager: {
      kind: 'llamacpp',
      request: async (p) => {
        if (p === '/models') {
          return {
            ok: true,
            status: 200,
            body: {
              data: [
                { id: 'synthetic-brain', aliases: ['brain-alias'], status: { value: 'loaded', args: ['--model', '/models/brain.gguf'] } },
                { id: 'alt-shared', status: { value: 'unloaded', args: ['--model', '/models/brain.gguf'] } },
                { id: 'alt-scan', status: { value: 'unloaded', args: ['--model', '/models/other.gguf'] } },
              ],
            },
          };
        }
        return { ok: true, status: 200, body: {} };
      },
      unload: async (...args) => { calls.push(['unload', ...args]); return { ok: true }; },
      unloadAnyway: async (...args) => { calls.push(['unloadAnyway', ...args]); return { ok: true }; },
      removeModel: async (name) => { calls.push(['removeModel', name]); return { ok: true, status: 200, unloaded: true }; },
    },
    modelsInstalled: async () => [
      { name: 'synthetic-brain', loaded: true },
      { name: 'alt-shared', loaded: false },
      { name: 'alt-scan', loaded: false },
    ],
    fetchReply: async (url, init) => {
      if (init.method === 'GET' && url.endsWith('/api/v1/models')) {
        return {
          ok: true,
          status: 200,
          body: {
            models: [
              { key: 'brain.gguf', modelId: 'synthetic-brain', sections: ['synthetic-brain', 'alt-shared', 'alt-scan'] },
              { key: 'other.gguf', modelId: 'synthetic-other', sections: ['synthetic-other'] },
            ],
          },
        };
      }
      return { ok: true, status: 200, body: { ok: true } };
    },
  });

  // Unload via router alias without allowPinnedUnload -> 409 pinned_model_protected.
  await f.call('POST', '/api/models/unload', { name: 'brain-alias' }, 'admin');
  assert.equal(f.sent.at(-1).status, 409);
  assert.equal(f.sent.pop().body.code, 'pinned_model_protected');
  assert.deepEqual(calls, []);

  // Unload via router alias WITH allowPinnedUnload: true -> 200 and forwards allowPinnedUnload: true.
  await f.call('POST', '/api/models/unload', { name: 'brain-alias', allowPinnedUnload: true }, 'admin');
  assert.deepEqual(f.sent.pop(), { status: 200, body: { ok: true } });
  assert.deepEqual(calls.pop(), ['unload', 'brain-alias', { allowPinnedUnload: true }]);

  // Delete via router alias, shared router path, and shared scan entry -> 409 pinned_model_protected.
  for (const target of ['brain-alias', 'alt-shared', 'alt-scan']) {
    await f.call('POST', '/api/models/delete', { name: target }, 'admin');
    const r = f.sent.pop();
    assert.equal(r.status, 409, target);
    assert.equal(r.body.code, 'pinned_model_protected', target);
    assert.equal(r.body.retryable, false, target);
  }
  assert.deepEqual(calls, [], 'no mutating manager calls on protected deletes');

  // 2. Cold-cache DELETE sections/:name and POST sections/:name/rename (F3).
  for (const [method, path, body] of [
    ['POST', '/api/model-manager/sections/synthetic-brain/rename', { newName: 'temp' }],
    ['POST', '/api/model-manager/sections/alt-shared/rename', { newName: 'temp' }],
    ['DELETE', '/api/model-manager/sections/alt-shared', undefined],
  ]) {
    f.scan.clear(); // force cold scan cache
    const fetchedBefore = f.fetched.length;
    await f.call(method, path, body, 'admin');
    const r = f.sent.pop();
    assert.equal(r.status, 409, `${method} ${path}`);
    assert.equal(r.body.code, 'pinned_model_protected', `${method} ${path}`);
    assert.equal(r.body.retryable, false, `${method} ${path}`);
    const newFetches = f.fetched.slice(fetchedBefore);
    assert.ok(newFetches.every((req) => req.init.method === 'GET'), `${method} ${path} must never forward mutating call`);
  }

  // Cold cache + unreachable loader fails closed with 409 on section delete/rename.
  const unreachable = fixture({
    env: { NOEVIA_PINNED_BRAIN_MODEL: 'synthetic-brain', MODEL_LOADER_URL: 'http://loader' },
    fetchReply: async () => ({ ok: false, status: 503, body: { error: 'down' } }),
  });
  await unreachable.call('DELETE', '/api/model-manager/sections/alt-shared', undefined, 'admin');
  assert.equal(unreachable.sent.at(-1).status, 409);
  assert.equal(unreachable.sent.pop().body.code, 'pinned_model_protected');

  // 3. POST /api/models/prune-missing exempts pinned brain (F5) while keeping unset baseline unchanged.
  const removedPinned = [];
  const prunePinned = fixture({
    env: { NOEVIA_PINNED_BRAIN_MODEL: ' synthetic-brain ', MODEL_LOADER_URL: 'http://loader' },
    modelsInstalled: async () => [
      { name: 'qa-present-1', source: 'preset', missingFile: false },
      { name: 'qa-present-2', source: 'preset', missingFile: false },
      { name: 'synthetic-brain', source: 'preset', missingFile: true },
      { name: 'qa-gone', source: 'preset', missingFile: true },
    ],
    fetchReply: async (url, init) => {
      if (init.method === 'GET' && url.endsWith('/api/v1/models')) {
        return { ok: true, status: 200, body: { models: [{ key: 'p1', modelId: 'qa-present-1' }] } };
      }
      if (init.method === 'GET' && url.endsWith('/api/v1/sections')) {
        return {
          ok: true,
          status: 200,
          body: {
            revision: 'r1',
            sections: [
              { name: 'qa-present-1', hasFile: true },
              { name: 'qa-present-2', hasFile: true },
              { name: 'synthetic-brain', hasFile: false },
              { name: 'qa-gone', hasFile: false },
            ],
          },
        };
      }
      if (init.method === 'DELETE' && url.includes('/api/v1/sections/')) {
        removedPinned.push(decodeURIComponent(url.split('/api/v1/sections/')[1].split('?')[0]));
        return { ok: true, status: 200, body: { ok: true } };
      }
      return { ok: true, status: 200, body: {} };
    },
  });
  await prunePinned.call('POST', '/api/models/prune-missing', undefined, 'admin');
  const pr = prunePinned.sent.pop();
  assert.equal(pr.status, 200);
  assert.deepEqual(pr.body.removed, ['qa-gone']);
  assert.deepEqual(removedPinned, ['qa-gone']);
});
