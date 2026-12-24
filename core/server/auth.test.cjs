'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { Readable, Writable } = require('node:stream');
const { frontTurn } = require('../tests/server/front-chat-turn.cjs');
const test = require('node:test');
// #2191 round 2: POST /api/projects is the Rust front's; fixtures are written as its create leaves them.
const { createProjectAs } = require('../tests/server/front-projects.cjs');

const testDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'cowork-auth-test-'));
process.env.DIARY_AUTH_TOKEN = 'test-cowork-token';
// #294: UI_AUTH_TOKEN no longer falls back to DIARY_AUTH_TOKEN, so the legacy bearer tests below
// need it set explicitly.
process.env.UI_AUTH_TOKEN = 'test-cowork-token';
process.env.UI_DATA_DIR = testDataDir;
// #1071: Node saves projects.json / free-chats.json only through the Rust project store.
require('../tests/server/project-store-server.cjs').installProjectStore(testDataDir, process.env, { reranker: true });
process.env.LEGACY_AUTH_COMPAT = 'true';
process.env.PUBLIC_ORIGIN = 'http://localhost';

const { handleRequest } = require('./index.cjs');

test.after(() => {
  fs.rmSync(testDataDir, { recursive: true, force: true });
});

async function request(url, { method = 'GET', headers = {}, body = '', peer } = {}) {
  const req = Readable.from(body ? [body] : []);
  req.url = url;
  req.method = method;
  req.headers = { host: 'localhost', ...headers };
  if (peer) req.socket = { remoteAddress: peer };

  const chunks = [];
  const responseHeaders = {};
  const res = new Writable({
    write(chunk, _encoding, callback) {
      chunks.push(Buffer.from(chunk));
      callback();
    },
  });
  res.statusCode = 200;
  res.headersSent = false;
  res.setHeader = (name, value) => { responseHeaders[name] = value; };
  res.writeHead = (status, nextHeaders = {}) => {
    if (res.headersSent) throw Object.assign(new Error('headers already sent'), {code:'ERR_HTTP_HEADERS_SENT'});
    res.statusCode = status;
    res.headersSent = true;
    Object.assign(responseHeaders, nextHeaders);
    return res;
  };

  const finished = new Promise((resolve, reject) => {
    res.once('finish', resolve);
    res.once('error', reject);
  });
  await handleRequest(req, res);
  await finished;
  return {
    status: res.statusCode,
    headers: responseHeaders,
    text: Buffer.concat(chunks).toString('utf8'),
  };
}

let adminId = '';
test.before(() => {
  // First-run setup is the Rust front's (#1071): the administrator the legacy bearer acts as is seeded.
  ({ id: adminId } = require('../tests/server/seed-account.cjs').seedAccount(testDataDir, { username: 'admin', displayName: 'Admin', publicOrigin: 'http://localhost' }));
});

test('rejects API requests without a token', async () => {
  // GET /api/chats/search is the Rust front's (rust-chat-search.cjs); a GET of the framing suggestion
  // is still Node's, behind the same gate (405 once signed in).
  const response = await request('/api/chat-framing/suggest');
  assert.equal(response.status, 401);
  assert.match(response.headers['WWW-Authenticate'] || '', /^Bearer /);
  assert.deepEqual(JSON.parse(response.text), { error: 'unauthorized' });
});

test('rejects API requests with the wrong token', async () => {
  const response = await request('/api/chat-framing/suggest', {
    headers: { authorization: 'Bearer wrong-token' },
  });
  assert.equal(response.status, 401);
});

test('accepts a valid bearer token', async () => {
  const response = await request('/api/chat-framing/suggest', {
    headers: { authorization: 'Bearer test-cowork-token' },
  });
  assert.equal(response.status, 405, 'signed in: the route itself answers');
  assert.deepEqual(JSON.parse(response.text), { error: 'method not allowed' });
});

test('provider creation is the Rust front\'s: Node refuses it before authentication and creates nothing', async () => {
  // The same API guard (401 signed out, then the shared and address rules) is asserted where the
  // route lives: noevia-rs tests/providers.rs. Node's mount cannot be reached by a stale route table.
  for (const headers of [{ 'content-type': 'application/json' }, { authorization: 'Bearer test-cowork-token', 'content-type': 'application/json' }]) {
    const refused = await request('/api/providers', { method: 'POST', headers, body: JSON.stringify({ label: 'Untrusted', baseUrl: 'https://example.invalid/v1' }) });
    assert.equal(refused.status, 503);
    assert.equal(JSON.parse(refused.text).code, 'RUST_PROVIDERS_OWNED');
  }
});

test('does not require auth for the static application shell', async () => {
  const response = await request('/');
  assert.notEqual(response.status, 401);
});

const adminHeaders = { authorization: 'Bearer test-cowork-token', 'content-type': 'application/json' };

test('the provider registry\'s other methods are refused too (the Rust front removes and edits rows)', async () => {
  for (const [method, url] of [['GET', '/api/providers'], ['PUT', '/api/providers/p1'], ['DELETE', '/api/providers/p1'], ['DELETE', '/api/providers/chatgpt']]) {
    const refused = await request(url, { method, headers: adminHeaders, body: method === 'PUT' ? '{}' : '' });
    assert.equal(refused.status, 503, `${method} ${url}`);
    assert.equal(JSON.parse(refused.text).code, 'RUST_PROVIDERS_OWNED');
  }
});

test('chat port S5: only the front\'s relay runs a turn; the relay is bound to its user; the gate probe', async () => {
  const body = JSON.stringify({ chatId: 'test', message: 'hello' });
  // Straight at the public path, signed in or not: refused before the gate and authentication.
  for (const headers of [adminHeaders, {}]) {
    const direct = await request('/api/chat', { method: 'POST', headers, body });
    assert.equal(direct.status, 503);
    assert.deepEqual(JSON.parse(direct.text), require('./rust-chat-turn.cjs').ROUTE_REFUSAL);
    assert.equal(direct.headers['X-Noevia-API'], '1');
  }
  // A relay naming another user than the credentials authenticate is signed out: Node's own 401 bytes.
  const [url, init] = frontTurn({ method: 'POST', headers: adminHeaders, body }, 'synthetic-someone-else');
  const wrong = await request(url, init);
  assert.equal(wrong.status, 401);
  assert.equal(wrong.text, JSON.stringify({ error: 'unauthorized' }));
  // Not from the front (no loopback peer): the 404 of an unknown path, nothing run.
  const stranger = await request(url, { ...init, peer: undefined });
  assert.equal(stranger.status, 404);
  // Chat port S8: the front's gate is an admission lease (rust-chat-admission.cjs); the old probe path is gone.
  const [, probeInit] = frontTurn({ method: 'POST', headers: {} }, '');
  const probe = await request('/internal/chat/gate', probeInit);
  assert.notEqual(probe.status, 204);
});

test('startup reranker client retains its private credential after the store removes it from env', async () => {
  assert.equal(process.env.NOEVIA_PROJECT_STORE_TOKEN, undefined, 'the secret must stay out of child environments');
  // Use the actual client installed by index.cjs, not a separately constructed test client.
  const value = await require('./rerank-settings.cjs').current().read();
  assert.deepEqual(value.view, { enabled: false, choice: null, source: 'deployment', options: [] });
  assert.equal(value.env.NOEVIA_FEATURE_RAG_RERANK, 'false');
});

test('chat reports upstream errors in SSE without writing headers twice', async (t) => {
  const projectId = createProjectAs(testDataDir, adminId, {name:'Failure test', model:'model', routing:'manual'}).id;
  for (const fetchStub of [async () => { throw new Error('offline'); }, async () => new Response('unavailable', {status:503})]) {
    t.mock.method(global, 'fetch', fetchStub);
    const result = await request(...frontTurn({method:'POST', headers:adminHeaders, body:JSON.stringify({projectId, chatId:'test', message:'hello'})}, adminId));
    assert.equal(result.status, 200);
    assert.match(result.text, /"type":"error"/);
    // #3627: error exits stop the stream cleanly without emitting a trailing done event.
    assert.doesNotMatch(result.text, /"type":"done"/);
    t.mock.restoreAll();
  }
});

test('empty SSE fallback refuses redirects and reconstructs split SSE lines', async (t) => {
  const projectId = createProjectAs(testDataDir, adminId, {name:'Stream test', model:'model', routing:'manual'}).id;
  let calls = 0;
  t.mock.method(global, 'fetch', async (_url, opts) => {
    assert.equal(opts.redirect, 'error');
    // #1785: the title request after a first reply is its own call, not part of the stream and its fallback.
    if (JSON.parse(opts.body).messages?.[0]?.content === require('./chat-title.cjs').TITLE_SYSTEM) return Response.json({choices:[{message:{content:'Stream Test'}}]});
    calls++;
    return calls === 1 ? new Response('') : Response.json({choices:[{message:{content:'fallback answer'}}]});
  });
  const result = await request(...frontTurn({method:'POST', headers:adminHeaders, body:JSON.stringify({projectId, chatId:'test', message:'hello'})}, adminId));
  assert.equal(calls, 2);
  assert.match(result.text, /fallback answer/);
  t.mock.restoreAll();
  t.mock.method(global, 'fetch', async () => new Response(new ReadableStream({start(controller) {
    const line = 'data: '+JSON.stringify({choices:[{delta:{content:'split answer'}}]})+'\n\n';
    controller.enqueue(new TextEncoder().encode(line.slice(0, 17)));
    controller.enqueue(new TextEncoder().encode(line.slice(17))); controller.close();
  }})));
  const split = await request(...frontTurn({method:'POST', headers:adminHeaders, body:JSON.stringify({projectId, chatId:'test', message:'hello'})}, adminId));
  assert.match(split.text, /split answer/);
});

test('a large authenticated request to a route the front owns is refused before its body is read', async () => {
  // POST /api/projects and the config route are the Rust front's (#2191 rounds 2 and 9; their 413 is tested in
  // noevia-rs): Node answers 503 without reading the body.
  const result = await request('/api/projects/p1/config', {method:'POST', headers:adminHeaders, body:'x'.repeat(1024*1024+1)});
  assert.equal(result.status, 503);
  assert.equal(JSON.parse(result.text).code, 'RUST_PROJECT_CONFIG_OWNED');
});

test('the diary file routes are the Rust front\'s: Node refuses them before auth and never reaches the sidecar', async (t) => {
  // The files/file proxies (their auth, add-on gate and 409 relay) moved to the front with the Diary proxy
  // port: noevia-rs crates/server-diary/tests/proxy_parity.rs:25 and bins/noevia-server/tests/diary.rs:1028.
  // The Diary preference is written by the Rust front (#1071); the chat test below needs it on.
  require('../tests/server/seed-account.cjs').setUserFeatures(testDataDir, adminId, { diaryEnabled: true });
  t.mock.method(globalThis, 'fetch', async () => { throw new Error('the sidecar must not be called'); });
  for (const [path, init] of [['/api/diary/files', {}], ['/api/diary/files', { headers: adminHeaders }],
    ['/api/diary/file', { method: 'PUT', headers: adminHeaders, body: JSON.stringify({path:'MEMORY.md',content:'edited',version:'old'}) }]]) {
    const r = await request(path, init);
    assert.equal(r.status, 503, path);
    assert.equal(JSON.parse(r.text).code, 'RUST_DIARY_OWNED', path);
  }
});
test('diary forwards browser date and selected day to the pipeline', async (t) => {
  let sent;
  t.mock.method(globalThis, 'fetch', async (_url, opts) => {
    sent = JSON.parse(opts.body);
    return Response.json({ choices:[{message:{content:'Reply',reasoning_content:'Synthetic provider reasoning'}}], diary:{decision:'logged'} });
  });
  const r = await request(...frontTurn({ method:'POST',headers:adminHeaders,body:JSON.stringify({spaceId:'diary',message:'Past day note',history:[],entryTime:'2026-09-07T10:00:00-04:00',entryDay:'2026-07-08'}) }, adminId));
  assert.equal(r.status,200);assert.equal(sent.entryDay,'2026-07-08');assert.equal(sent.entryTime,'2026-09-07T10:00:00-04:00');
  assert.match(r.text, /"type":"reasoning","text":"Synthetic provider reasoning"/);
});

// The profile, the Diary preference and appearance are the Rust front's (#1071; noevia-rs crates/server-account).
