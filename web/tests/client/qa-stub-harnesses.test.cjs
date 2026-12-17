// The v2 QA stub (QA_HARNESSES=1) answers /api/code/harnesses and /api/code/policy in the plan 2026-12-03-9slot-autorouter §3.1 / §3.3 shape,
// so the Playwright walk (qa/v2-agent-harnesses.cjs) drives the same registry and Always / Ask / Never rule the UI is built against.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');

const call = (port, method, p, obj, cookie) => new Promise((resolve, reject) => {
  const data = obj === undefined ? '' : JSON.stringify(obj);
  const headers = { 'content-type': 'application/json', 'content-length': Buffer.byteLength(data), ...(cookie ? { cookie } : {}) };
  const r = http.request({ host: '127.0.0.1', port, path: p, method, headers }, (res) => {
    let d = ''; res.on('data', (c) => { d += c; }); res.on('end', () => resolve({ status: res.statusCode, body: d ? JSON.parse(d) : null, headers: res.headers }));
  });
  r.on('error', reject); r.end(data);
});

test('stub serves the harness registry and the policy profile; Always for a write is refused', async (t) => {
  const port = 31900 + Math.floor(Math.random() * 300);
  const dist = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-stub-dist-'));
  const realCreate = http.createServer;
  let server;
  http.createServer = (...a) => { server = realCreate.apply(http, a); return server; };
  const savedArgv = process.argv[2];
  process.argv[2] = String(port);
  process.env.QA_DIST = dist;
  process.env.QA_HARNESSES = '1';
  const log = console.log; console.log = () => {};
  try { require('../../qa/v2-stub-server.cjs'); } finally { http.createServer = realCreate; console.log = log; process.argv[2] = savedArgv; }
  t.after(() => { server.close(); server.closeAllConnections?.(); fs.rmSync(dist, { recursive: true, force: true }); });
  if (!server.listening) await new Promise((resolve) => server.once('listening', resolve));

  const login = async (username) => {
    const r = await call(port, 'POST', '/api/auth/login/password', { username, password: 'qa-v2-password' });
    return (r.headers['set-cookie'] || []).map((c) => c.split(';')[0]).join('; ');
  };
  const admin = await login('qa-v2');


  const features = await call(port, 'GET', '/api/features', undefined, admin);
  assert.equal(features.body.flags.codeHarness, true);

  const list = await call(port, 'GET', '/api/code/harnesses', undefined, admin);
  assert.equal(list.status, 200);
  for (const h of list.body.harnesses) assert.deepEqual(Object.keys(h).sort(), ['authModes', 'available', 'id', 'label', 'localEndpoint', 'reason', 'signedIn', 'version']);
  assert.equal(list.body.harnesses.find((h) => !h.available).reason, 'cannot_pin');

  const policy = await call(port, 'GET', '/api/code/policy', undefined, admin);
  assert.deepEqual(policy.body.policy, { read_workspace: 'always', edit_workspace: 'ask', shell: 'ask', network: 'ask', read_outside_workspace: 'ask', mcp_tools: 'ask', os_actions: 'ask' }, 'nothing saved: reading in the project is allowed, the rest asks');
  const next = { ...policy.body.policy, read_workspace: 'always', network: 'never' };
  assert.deepEqual((await call(port, 'PUT', '/api/code/policy', { policy: next }, admin)).body.policy, next);
  assert.deepEqual((await call(port, 'GET', '/api/code/policy', undefined, admin)).body.policy, next);
  for (const write of ['edit_workspace', 'shell', 'os_actions']) {
    const r = await call(port, 'PUT', '/api/code/policy', { policy: { ...next, [write]: 'always' } }, admin);
    assert.equal(r.status, 400, `${write}: Always refused`);
  }
  assert.deepEqual((await call(port, 'GET', '/api/code/policy', undefined, admin)).body.policy, next, 'a refused save changes nothing');

  // #291: a saved chat whose replies keep who answered and the busy notice.
  const ws = await call(port, 'GET', '/api/workspace', undefined, admin);
  assert.ok(ws.body.freeChats.some((c) => c.id === 'qa-disclosure'), 'the saved disclosure chat is listed');
  const saved = (await call(port, 'GET', '/api/chats/qa-disclosure/history', undefined, admin)).body.history;
  assert.deepEqual(saved.filter((h) => h.answeredBy).map((h) => h.answeredBy), [{ kind: 'cloud', label: 'QA cloud account' }]);
  assert.deepEqual(saved.filter((h) => h.overflow).map((h) => h.overflow), [{ label: 'QA quick lane', busyWith: 'image_gen' }]);
});
