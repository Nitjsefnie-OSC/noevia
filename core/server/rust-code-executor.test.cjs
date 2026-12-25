'use strict';
// Rust port R7: NOEVIA_CODE_EXECUTOR=rust hands Code tasks to the Rust front. Unset, nothing changes; set, this
// process recovers no code journal, starts, answers and cancels nothing, and only says what the front cannot know.
const assert = require('node:assert/strict');
const http = require('node:http');
const test = require('node:test');
const { PATH, frontOwnsCode, frontOwnsRelay, createCodeEngineBridge } = require('./rust-code-executor.cjs');
const { startEngineRelayFromEnv } = require('./code-machine.cjs');
const fs = require('node:fs');
const path = require('node:path');
const { createTaskFactsBridge, PATH: FACTS_PATH } = require('./rust-task-facts.cjs');
const { json, readJson } = require('./http.cjs');

const SECRET = 's'.repeat(40);

test('the front always owns Code tasks, whatever NOEVIA_CODE_EXECUTOR says', () => {
  assert.equal(frontOwnsCode({}), true);
  assert.equal(frontOwnsCode({ NOEVIA_CODE_EXECUTOR: 'node' }), true);
});

test('the relay port is the front\'s only with NOEVIA_RUST_CODE_RELAY exactly 1', () => {
  assert.equal(frontOwnsRelay({}), false);
  for (const v of ['', '0', 'true', ' 1', '1 ', '01', 'yes']) assert.equal(frontOwnsRelay({ NOEVIA_RUST_CODE_RELAY: v }), false, v);
  assert.equal(frontOwnsRelay({ NOEVIA_RUST_CODE_RELAY: '1' }), true);
});

test('with the front owning the relay this process keeps the relay URL and binds nothing', async () => {
  const free = await new Promise((resolve) => { const s = http.createServer(); s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); }); });
  const env = { CODE_ENGINE_RELAY_PORT: String(free), CODE_ENGINE_RELAY_BIND: '127.0.0.1', CODE_EGRESS_HOST: 'egress' };
  const owned = startEngineRelayFromEnv(env, { chatMachines: null, target: () => null, interfaces: () => ({ lo: [{ address: '127.0.0.1' }] }),
    listen: !frontOwnsRelay({ ...env, NOEVIA_RUST_CODE_RELAY: '1' }) });
  assert.equal(owned.server, null);
  assert.equal(owned.url, `http://egress:${free}/v1`);
  await new Promise((r) => setTimeout(r, 50));
  await assert.rejects(fetch(`http://127.0.0.1:${free}/v1/models`, { signal: AbortSignal.timeout(2000) }));
  // Switch off: the same environment binds the port as today.
  const today = startEngineRelayFromEnv(env, { chatMachines: null, target: () => null, interfaces: () => ({ lo: [{ address: '127.0.0.1' }] }),
    listen: !frontOwnsRelay(env) });
  assert.ok(today.server);
  await new Promise((resolve, reject) => { today.server.once('listening', resolve); today.server.once('error', reject); });
  const r = await fetch(`http://127.0.0.1:${free}/v1/models`, { signal: AbortSignal.timeout(2000) });
  assert.equal(r.status, 401);
  await new Promise((resolve) => today.server.close(resolve));
  const index = fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8');
  assert.match(index, /listen: !require\('\.\/rust-code-executor\.cjs'\)\.frontOwnsRelay\(process\.env\),/);
});

async function serve(handle) {
  const server = http.createServer(async (req, res) => { if (!await handle(req, res)) { res.statusCode = 599; res.end(); } });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const call = async (body, { secret = SECRET, method = 'POST', url = PATH, headers = {} } = {}) => {
    const r = await fetch(`http://127.0.0.1:${server.address().port}${url}`, { method, headers: { 'x-noevia-store-token': secret, ...headers },
      ...(method === 'POST' ? { body: typeof body === 'string' ? body : JSON.stringify(body) } : {}) });
    return { status: r.status, body: await r.json().catch(() => null) };
  };
  return { call, close: () => new Promise((resolve) => server.close(resolve)) };
}

function engineBridge(over = {}) {
  const seen = [];
  // The lookups answer only inside the caller's scope, as currentWorkspace() does: run outside it, they throw.
  let current = null;
  const scoped = () => { if (!current) throw Error('no request scope'); return current; };
  const handle = createCodeEngineBridge({
    secret: SECRET, json, readJson, log: () => {},
    asUser: async (user, fn) => { seen.push(['user', user]); current = user; try { return await fn(); } finally { current = null; } },
    getProject: (id) => (id === `${scoped()}-project` || (scoped() === 'qa-user' && id === 'qa-project') ? { id, name: 'QA project' } : null),
    engine: over.engine ?? (() => ({ baseUrl: 'http://qa-engine.invalid:8080/v1', apiKey: `${scoped()}-key`, model: 'qa-model', contextTokens: 8192 })),
    machine: over.machine ?? (() => false),
    paused: over.paused ?? (() => false),
    context: over.context ?? ((project) => `QA context for ${project.id} as ${scoped()}`),
    ...(over.role ? { role: over.role } : {}),
    ...(over.roleWanted ? { roleWanted: over.roleWanted } : {}),
  });
  return { seen, handle };
}

test('the engine bridge answers one start\'s facts, as that user, for that user\'s project only', async () => {
  const { seen, handle } = engineBridge();
  const s = await serve(handle);
  try {
    assert.deepEqual(await s.call({ user: 'qa-user', projectId: 'qa-project' }), { status: 200, body: {
      engine: { baseUrl: 'http://qa-engine.invalid:8080/v1', apiKey: 'qa-user-key', model: 'qa-model', contextTokens: 8192 },
      machine: false, paused: false, context: 'QA context for qa-project as qa-user' } });
    assert.deepEqual(seen, [['user', 'qa-user']]);
    assert.deepEqual(await s.call({ user: 'qa-user', projectId: 'elsewhere' }), { status: 404, body: { error: 'project not found' } });
    // Another user's project is not this user's, and that user's own lookups answer as that user.
    assert.deepEqual(await s.call({ user: 'qa-other', projectId: 'qa-project' }), { status: 404, body: { error: 'project not found' } });
    assert.equal((await s.call({ user: 'qa-other', projectId: 'qa-other-project' })).body.context, 'QA context for qa-other-project as qa-other');
  } finally { await s.close(); }
  // On a machine there is no engine here and no pause; unset values are nulls.
  const remote = await serve(engineBridge({ machine: () => true, paused: () => true }).handle);
  try {
    assert.deepEqual((await remote.call({ user: 'qa-user', projectId: 'qa-project' })).body, { engine: null, machine: true, paused: false, context: 'QA context for qa-project as qa-user' });
  } finally { await remote.close(); }
  const bare = await serve(engineBridge({ engine: () => ({ baseUrl: null, model: undefined }), paused: () => true, context: () => undefined }).handle);
  try {
    assert.deepEqual((await bare.call({ user: 'qa-user', projectId: 'qa-project' })).body, {
      engine: { baseUrl: null, apiKey: null, model: null, contextTokens: null }, machine: false, paused: true, context: '' });
  } finally { await bare.close(); }
  const broken = await serve(engineBridge({ engine: () => { throw Error('QA provider store down'); } }).handle);
  try {
    assert.deepEqual(await broken.call({ user: 'qa-user', projectId: 'qa-project' }), { status: 503, body: { error: 'Code engine facts are unavailable.' } });
  } finally { await broken.close(); }
});

test('the engine bridge knows no project the app keeps for itself and none that names the Diary, and reads nothing of it', async () => {
  for (const projectId of ['cowork-diary-extras', 'cowork-chat-context-qa', 'specialist-qa', 'diary-qa', 'Diary']) {
    const looked = [];
    const s = await serve(createCodeEngineBridge({ secret: SECRET, json, readJson, log: () => {}, asUser: async (user, fn) => { looked.push(user); return fn(); },
      getProject: (id) => { looked.push(id); return { id, name: 'QA' }; }, engine: () => null, machine: () => false, paused: () => false, context: () => 'QA PRIVATE' }));
    try {
      assert.deepEqual(await s.call({ user: 'qa-user', projectId }), { status: 404, body: { error: 'project not found' } }, projectId);
      assert.deepEqual(looked, [], projectId);
    } finally { await s.close(); }
  }
});

test('with `role` the engine bridge also answers the role engine\'s endpoint, and nothing of the provider but its schema capability', async () => {
  const role = () => ({ baseUrl: 'http://qa-provider.invalid:8080/v1', apiKey: 'qa-provider-key', model: 'qa-model', external: false,
    provider: { id: 'qa-provider', apiKey: 'qa-provider-key', capabilities: { jsonSchemaParam: true } } });
  const wanted = () => true;
  const s = await serve(engineBridge({ role, roleWanted: wanted }).handle);
  try {
    assert.deepEqual((await s.call({ user: 'qa-user', projectId: 'qa-project' })).body.role,
      { baseUrl: 'http://qa-provider.invalid:8080/v1', apiKey: 'qa-provider-key', model: 'qa-model', external: false, jsonSchema: true });
  } finally { await s.close(); }
  // An external provider's key stays here.
  const external = await serve(engineBridge({ role: () => ({ ...role(), external: true }), roleWanted: wanted }).handle);
  try {
    assert.deepEqual((await external.call({ user: 'qa-user', projectId: 'qa-project' })).body.role,
      { baseUrl: 'http://qa-provider.invalid:8080/v1', apiKey: null, model: 'qa-model', external: true, jsonSchema: true });
  } finally { await external.close(); }
  // With the pipeline and the Planner review off (or unsaid), no role at all, and the role is never read.
  let read = 0;
  for (const roleWanted of [() => false, undefined]) {
    const off = await serve(engineBridge({ role: () => { read++; return role(); }, roleWanted }).handle);
    try {
      const body = (await off.call({ user: 'qa-user', projectId: 'qa-project' })).body;
      assert.equal('role' in body, false);
      assert.equal(body.machine, false);
    } finally { await off.close(); }
  }
  assert.equal(read, 0);
  const bare = await serve(engineBridge({ role: () => ({ external: 'yes' }), roleWanted: wanted }).handle);
  try {
    assert.deepEqual((await bare.call({ user: 'qa-user', projectId: 'qa-project' })).body.role,
      { baseUrl: null, apiKey: null, model: null, external: false, jsonSchema: false });
  } finally { await bare.close(); }
  const remote = await serve(engineBridge({ role, roleWanted: wanted, machine: () => true }).handle);
  try { assert.equal((await remote.call({ user: 'qa-user', projectId: 'qa-project' })).body.role, null); } finally { await remote.close(); }
});

test('the engine bridge is an unknown path to anyone else, and refuses a malformed call', async () => {
  const s = await serve(engineBridge().handle);
  try {
    assert.equal((await s.call({}, { url: '/internal/code/other' })).status, 599, 'another path is not this bridge\'s');
    assert.deepEqual(await s.call({ user: 'qa-user', projectId: 'qa-project' }, { secret: 'wrong' }), { status: 404, body: { error: 'Not found' } });
    assert.deepEqual(await s.call({ user: 'qa-user', projectId: 'qa-project' }, { headers: { 'x-forwarded-for': '203.0.113.9' } }), { status: 404, body: { error: 'Not found' } });
    assert.deepEqual(await s.call(null, { method: 'GET' }), { status: 404, body: { error: 'Not found' } });
    assert.deepEqual(await s.call('{'), { status: 400, body: { error: 'invalid JSON' } });
    for (const body of [{}, { user: 'qa-user' }, { projectId: 'qa-project' }, { user: '', projectId: 'qa-project' }, { user: 'qa-user', projectId: 7 }]) {
      assert.deepEqual(await s.call(body), { status: 400, body: { error: 'A user and a project are required.' } }, JSON.stringify(body));
    }
  } finally { await s.close(); }
});

test('with the front owning Code, the facts bridge answers the flag only and opens no store', async () => {
  const opened = [];
  const handle = createTaskFactsBridge({
    secret: SECRET, json, readJson, log: () => {}, frontOwns: () => true,
    features: { enabled: () => true },
    services: { code: { facts() { throw Error('not asked'); } }, browser: { facts: () => { opened.push('browser'); return { approvals: {} }; } } },
    workspace: () => ({}), asUser: (user, fn) => fn(),
  });
  const s = await serve(handle);
  try {
    assert.deepEqual((await s.call({ user: 'u1', surface: 'code', admin: true }, { url: FACTS_PATH })).body, { enabled: true, owner: 'front' });
    assert.deepEqual((await s.call({ user: 'u1', surface: 'code', admin: false }, { url: FACTS_PATH })).body, { enabled: true });
    assert.deepEqual(opened, []);
    assert.deepEqual((await s.call({ user: 'u1', surface: 'browser', admin: true }, { url: FACTS_PATH })).body, { enabled: true, facts: { approvals: {} } });
    assert.deepEqual(opened, ['browser'], 'Browser mode is not the front\'s');
  } finally { await s.close(); }
});

// Removed with the Node Code executor (the Rust front's crates replay these): the createCodeService frontOwned test (the service is gone; the front owns every Code task).

// Removed with the Node Code executor (the Rust front's crates replay these): the index.cjs source-text check of the frontOwned/frontOwnsCode wiring (the switch is gone).
