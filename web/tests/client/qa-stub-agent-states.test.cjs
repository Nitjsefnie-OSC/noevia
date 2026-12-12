const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const { once } = require('node:events');
const path = require('node:path');

async function stub(t, env = {}) {
  // In-process ephemeral listener is registered by the hermetic network guard.
  const filename = path.resolve(__dirname, '../../qa/v2-stub-server.cjs');
  const saved = { AGENTS_BACKEND: process.env.AGENTS_BACKEND, QA_AGENT_STATES: process.env.QA_AGENT_STATES };
  Object.assign(process.env, { AGENTS_BACKEND: '', QA_AGENT_STATES: '', ...env });
  const signals = ['SIGTERM', 'SIGINT', 'SIGHUP'];
  const listeners = signals.map((sig) => process.listeners(sig));
  const create = http.createServer, argv = process.argv[2], log = console.log;
  let server;
  http.createServer = (...args) => { server = create(...args); return server; };
  process.argv[2] = '0'; console.log = () => {};
  try { delete require.cache[filename]; require(filename); }
  finally { http.createServer = create; process.argv[2] = argv; console.log = log; }
  t.after(async () => {
    const closed = once(server, 'close'); server.close(); server.closeAllConnections?.(); await closed;
    for (const [key, value] of Object.entries(saved)) { if (value === undefined) delete process.env[key]; else process.env[key] = value; }
    signals.forEach((sig, i) => { for (const fn of process.listeners(sig)) if (!listeners[i].includes(fn)) process.removeListener(sig, fn); });
    delete require.cache[filename];
  });
  if (!server.listening) await once(server, 'listening');
  const port = server.address().port;
  const call = async (route, body, method = body === undefined ? 'GET' : 'POST') => {
    const res = await fetch(`http://127.0.0.1:${port}${route}`, { method, headers: { 'content-type': 'application/json' }, ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(5000) });
    return { status: res.status, body: await res.json(), allow: res.headers.get('allow') };
  };
  const login = async (username = 'qa-v2') => assert.equal((await call('/api/auth/login/password', { username, password: 'qa-v2-password' })).status, 200);
  return { call, login };
}

const approval = '/api/agents/approvals/qa-pelican-approval-pending';

test('agent fixtures require both startup switches; legacy approvals stay unavailable', async (t) => {
  for (const env of [{}, { QA_AGENT_STATES: '1' }, { AGENTS_BACKEND: '1' }]) {
    await t.test(JSON.stringify(env), async (t) => {
      const { call, login } = await stub(t, env);
      await login();
      assert.notEqual((await call('/api/features')).body.flags.agents, true);
      assert.equal((await call(approval, { choice: 'approve' })).status, 404);
      const runs = await call('/api/agents/runs');
      assert.equal(runs.status, env.AGENTS_BACKEND === '1' ? 200 : 404);
      if (runs.status === 200) assert.ok(runs.body.runs.every((r) => !r.id.startsWith('qa-pelican-')));
      await call('/api/qa-agents', { QA_AGENT_STATES: '1', AGENTS_BACKEND: '1' });
      assert.equal((await call(approval, { choice: 'approve' })).status, 404, 'request cannot enable startup fixtures');
    });
  }
});

test('fixtures are admin-only; decisions are validated, terminal and reflected in run summaries', async (t) => {
  const { call, login } = await stub(t, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' });
  assert.equal((await call('/api/agents/summary')).status, 401);
  await login('qa-member');
  for (const route of ['/api/agents/summary', '/api/agents/feed', '/api/agents/runs', '/api/agents/runs/qa-pelican-ongoing']) assert.equal((await call(route)).status, 404);
  assert.equal((await call(approval, { choice: 'approve' })).status, 404);
  await login();
  assert.equal((await call('/api/features')).body.flags.agents, true);
  const feed = (await call('/api/agents/feed')).body.items;
  assert.deepEqual(feed.filter((f) => f.approval).map((f) => f.approval.state).sort(), ['expired', 'open', 'rejected']);
  const summary = (await call('/api/agents/summary')).body;
  assert.equal(summary.needsYou, 1); assert.equal(summary.running, 1);
  const ongoing = (await call('/api/agents/runs/qa-pelican-ongoing')).body;
  assert.deepEqual(ongoing.steps.map((s) => s.state), ['done', 'done', 'running']);
  assert.equal(ongoing.toolCalls, 0);
  for (const body of [{}, null, [], { choice: 'allow' }, { choice: 'approve', extra: true }]) assert.equal((await call(approval, body)).status, 400);
  const wrongMethod = await call(approval);
  assert.equal(wrongMethod.status, 405); assert.equal(wrongMethod.allow, 'POST');
  assert.equal((await call('/api/agents/approvals/unknown', { choice: 'approve' })).status, 404);
  assert.equal((await call(approval, { choice: 'approve' })).body.state, 'approved');
  assert.equal((await call(approval, { choice: 'reject' })).body.state, 'approved', 'first decision wins');
  assert.equal((await call('/api/agents/runs/qa-pelican-pending')).body.state, 'running');
  assert.equal((await call('/api/agents/summary')).body.needsYou, 0);
  for (const [name, state] of [['denied', 'rejected'], ['expired', 'expired']]) {
    assert.equal((await call(`/api/agents/approvals/qa-pelican-approval-${name}`, { choice: 'approve' })).body.state, state);
    assert.equal((await call(`/api/agents/runs/qa-pelican-${name}`)).body.state, 'cancelled');
  }
  await call('/api/auth/logout', {});
  assert.equal((await call(approval, { choice: 'approve' })).status, 401);
});

test('denying a pending fixture cancels only its synthetic run', async (t) => {
  const { call, login } = await stub(t, { AGENTS_BACKEND: '1', QA_AGENT_STATES: '1' });
  await login();
  assert.equal((await call(approval, { choice: 'reject' })).body.state, 'rejected');
  assert.equal((await call('/api/agents/runs/qa-pelican-pending')).body.state, 'cancelled');
  assert.equal((await call('/api/agents/runs/qa-pelican-ongoing')).body.state, 'running');
});
