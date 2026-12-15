'use strict';
// Sign-in slice 3c: the account's Claude subscription in chats (cli-turn-client.cjs). Synthetic only: a fake internal
// store listener on loopback stands in for the Rust front.

const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');
const cliTurn = require('./cli-turn-client.cjs');
const { createProviderRegistry } = require('./providers.cjs');

const TOKEN = 'synthetic-store-token-0123456789abcdef';

/** A fake store listener: records each request, answers with `reply(req, body, res)`. */
async function fakeStore(reply) {
  const seen = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => { body += c; });
    req.on('end', () => {
      const rec = { method: req.method, url: req.url, headers: req.headers, body, closed: false };
      seen.push(rec);
      res.on('close', () => { rec.closed = true; });
      reply(req, body, res);
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return { seen, server, env: { NOEVIA_PROJECT_STORE_PORT: String(server.address().port), NOEVIA_PROJECT_STORE_TOKEN: TOKEN } };
}

const sse = (frames) => frames.map((f) => `data: ${JSON.stringify(f)}\n\n`).join('');
const TURN = [
  { t: 'turn', ev: { type: 'init', model: 'x' } },
  { t: 'turn', ev: { type: 'text', text: 'Hello ' } },
  { t: 'turn', ev: { type: 'text', text: 'there' } },
  { t: 'turn', ev: { type: 'result', usage: { input_tokens: 3, output_tokens: 2 } } },
  { t: 'end' },
];
const chatBody = (extra = {}) => JSON.stringify({
  model: 'claude-cli',
  stream: true,
  messages: [
    { role: 'system', content: 'SYSTEM PROMPT WITH MEMORY: secret-memory-fact' },
    { role: 'user', content: 'an earlier question' },
    { role: 'assistant', content: 'an earlier answer' },
    { role: 'user', content: [{ type: 'text', text: 'What I typed now' }, { type: 'image_url', image_url: { url: 'data:x' } }] },
  ],
  tools: [{ type: 'function', function: { name: 'diary_search' } }],
  ...extra,
});

test('only the last message the person typed goes to the internal turn path, with the store token', async () => {
  const store = await fakeStore((req, body, res) => { res.writeHead(200, { 'content-type': 'text/event-stream' }); res.end(sse(TURN)); });
  try {
    const f = cliTurn.fetchFor('user-a', { env: store.env });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    assert.equal(r.status, 200);
    const text = await r.text();
    assert.equal(store.seen.length, 1);
    const req = store.seen[0];
    assert.equal(req.method, 'POST');
    assert.equal(req.url, '/v1/cli/turn');
    assert.equal(req.headers['x-noevia-store-token'], TOKEN);
    assert.deepEqual(JSON.parse(req.body), { userId: 'user-a', prompt: 'What I typed now' });
    for (const leaked of ['secret-memory-fact', 'an earlier', 'diary_search']) assert.ok(!req.body.includes(leaked), leaked);
    // The relayed turn as /chat/completions chunks, then [DONE].
    const chunks = text.split('\n\n').filter(Boolean).map((l) => l.slice(6));
    assert.equal(chunks.at(-1), '[DONE]');
    const parsed = chunks.slice(0, -1).map((c) => JSON.parse(c));
    assert.equal(parsed.map((c) => c.choices[0].delta.content || '').join(''), 'Hello there');
    const last = parsed.at(-1);
    assert.equal(last.choices[0].finish_reason, 'stop');
    assert.deepEqual(last.usage, { prompt_tokens: 3, completion_tokens: 2 });
  } finally { store.server.close(); }
});

test('a non-streamed request gets one completion; an error event is an error', async () => {
  let frames = TURN;
  const store = await fakeStore((req, body, res) => { res.writeHead(200); res.end(sse(frames)); });
  try {
    const f = cliTurn.fetchFor('user-a', { env: store.env });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody({ stream: false }) });
    const c = await r.json();
    assert.equal(c.choices[0].message.content, 'Hello there');
    frames = [{ t: 'turn', ev: { type: 'error', kind: 'cancelled' } }, { t: 'end' }];
    const e = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody({ stream: false }) });
    assert.equal(e.status, 502);
    assert.match((await e.json()).error.message, /cancelled/);
    // The front ends a turn with a reason when it ran too long or the runner stopped: an error, never a silent end.
    for (const [error, words] of [['too_long', /ran too long/], ['interrupted', /interrupted/]]) {
      frames = [{ t: 'turn', ev: { type: 'text', text: 'Hel' } }, { t: 'end', error }];
      const x = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody({ stream: false }) });
      assert.equal(x.status, 502, error);
      assert.match((await x.json()).error.message, words);
    }
  } finally { store.server.close(); }
});

test('refusals from the front become plain messages; nothing is sent without a typed message, a token or the chat path', async () => {
  let status = 404;
  const store = await fakeStore((req, body, res) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end('{"error":"not found"}'); });
  try {
    const f = cliTurn.fetchFor('user-a', { env: store.env });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    assert.equal(r.status, 404);
    assert.match((await r.json()).error.message, /turned off/);
    status = 429;
    assert.match((await (await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() })).json()).error.message, /busy/);
    const before = store.seen.length;
    const noText = JSON.stringify({ stream: true, messages: [{ role: 'system', content: 'x' }] });
    assert.equal((await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: noText })).status, 400);
    assert.equal((await f(`${cliTurn.BASE_URL}/images/generations`, { method: 'POST', body: chatBody() })).status, 404);
    const noToken = cliTurn.fetchFor('user-a', { env: { NOEVIA_PROJECT_STORE_PORT: store.env.NOEVIA_PROJECT_STORE_PORT } });
    assert.equal((await noToken(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() })).status, 503);
    assert.equal(store.seen.length, before, 'none of those reached the store');
  } finally { store.server.close(); }
});

test('the chat aborting closes the internal request (the front then cancels the turn)', async () => {
  const store = await fakeStore((req, body, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.write(sse([{ t: 'turn', ev: { type: 'init' } }]));
  });
  try {
    const ac = new AbortController();
    const f = cliTurn.fetchFor('user-a', { env: store.env });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody(), signal: ac.signal });
    const reader = r.body.getReader();
    ac.abort();
    await reader.read().catch(() => {});
    const deadline = Date.now() + 3000;
    while (!store.seen[0]?.closed && Date.now() < deadline) await new Promise((res) => setTimeout(res, 20));
    assert.equal(store.seen[0].closed, true);
  } finally { store.server.closeAllConnections?.(); store.server.close(); }
});

test('getProvider answers the never-stored row by its id, never a stored one in its place, and nothing reachable', () => {
  const PROVIDERS = [
    { id: 'default', label: 'Engine', baseUrl: 'http://127.0.0.1:9/v1' },
    { id: 'claude-cli', label: 'planted', baseUrl: 'http://198.51.100.7/v1', apiKey: 'sk-planted' },
  ];
  const { getProvider } = createProviderRegistry({ PROVIDERS, DEFAULT_PROVIDER_ID: 'default' });
  const row = getProvider('claude-cli');
  assert.equal(row.kind, 'claude-cli');
  assert.equal(row.baseUrl, cliTurn.BASE_URL);
  assert.ok(new URL(row.baseUrl).hostname.endsWith('.invalid'));
  assert.equal(row.apiKey, '');
  assert.equal(row.external, true);
  assert.equal(row.shared, false);
  assert.ok(cliTurn.isCliTurnProvider(row));
  assert.ok(!cliTurn.isCliTurnProvider(getProvider('default')));
});
