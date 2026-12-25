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
  { t: 'turn', ev: { type: 'result', usage: { input: 3, output: 2, cacheRead: 0, cacheCreate: 0 } } },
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

const TYPED = 'What I typed now';
/** A fresh shim per call (each is one turn), bound to what the person typed. */
const shim = (env, extra = {}) => cliTurn.fetchFor('user-a', { env, prompt: TYPED, ...extra });

test('only the message the person typed goes to the internal turn path, with the store token and their session cookie', async () => {
  const store = await fakeStore((req, body, res) => { res.writeHead(200, { 'content-type': 'text/event-stream' }); res.end(sse(TURN)); });
  try {
    const f = shim(store.env, { cookie: 'cowork_session=synthetic; cowork_csrf=synthetic' });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    assert.equal(r.status, 200);
    const text = await r.text();
    assert.equal(store.seen.length, 1);
    const req = store.seen[0];
    assert.equal(req.method, 'POST');
    assert.equal(req.url, '/v1/cli/turn');
    assert.equal(req.headers['x-noevia-store-token'], TOKEN);
    assert.equal(req.headers.cookie, 'cowork_session=synthetic; cowork_csrf=synthetic');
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
    const f = (...a) => shim(store.env)(...a);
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
    // T2 #3997 L2: the front's stream ending with no end frame (a restart, a dropped connection) is an error too.
    frames = [{ t: 'turn', ev: { type: 'text', text: 'Hel' } }];
    const cut = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody({ stream: false }) });
    assert.equal(cut.status, 502);
    assert.match((await cut.json()).error.message, /interrupted/);
  } finally { store.server.close(); }
});

test('T2 #3997 H2: the bound typed text is the prompt, whatever the wire carries (files, summaries, tool notes); one turn per chat request', async () => {
  const store = await fakeStore((req, body, res) => { res.writeHead(200, { 'content-type': 'text/event-stream' }); res.end(sse(TURN)); });
  try {
    const f = shim(store.env);
    // What chat.cjs can put in the last user message: an attached files block, a summary request, a tool note.
    const wire = JSON.stringify({ stream: true, messages: [
      { role: 'system', content: 'Summarize conversation history for continuation.' },
      { role: 'user', content: `FILES-BLOCK-SECRET\n\nAPPLIED-TOOL-NOTE\n\n${JSON.stringify({ previousSummary: 'SUMMARY-SECRET', messages: [{ role: 'user', content: 'OLDER-SECRET' }] })}` },
    ] });
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: wire });
    assert.equal(r.status, 200);
    await r.text();
    assert.equal(store.seen.length, 1);
    assert.deepEqual(JSON.parse(store.seen[0].body), { userId: 'user-a', prompt: TYPED });
    for (const leaked of ['FILES-BLOCK', 'SUMMARY', 'OLDER', 'APPLIED-TOOL', 'Summarize']) assert.ok(!store.seen[0].body.includes(leaked), leaked);
    // A second call through the same shim (a retry, a tool round, a summary) starts no second turn.
    const again = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    assert.equal(again.status, 409);
    assert.equal(store.seen.length, 1, 'nothing more reached the store');
    // No bound text (a caller that did not bind it): refused, and nothing read from the wire.
    const unbound = cliTurn.fetchFor('user-a', { env: store.env });
    assert.equal((await unbound(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() })).status, 400);
    assert.equal(store.seen.length, 1);
  } finally { store.server.close(); }
});

test('refusals from the front become plain messages; nothing is sent without a typed message, a token or the chat path', async () => {
  let status = 404;
  const store = await fakeStore((req, body, res) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end('{"error":"not found"}'); });
  try {
    const f = (...a) => shim(store.env)(...a);
    const r = await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    assert.equal(r.status, 404);
    assert.match((await r.json()).error.message, /turned off/);
    status = 429;
    assert.match((await (await f(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() })).json()).error.message, /busy/);
    const before = store.seen.length;
    const noText = cliTurn.fetchFor('user-a', { env: store.env, prompt: '   ' });
    assert.equal((await noText(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() })).status, 400);
    assert.equal((await f(`${cliTurn.BASE_URL}/images/generations`, { method: 'POST', body: chatBody() })).status, 404);
    const noToken = shim({ NOEVIA_PROJECT_STORE_PORT: store.env.NOEVIA_PROJECT_STORE_PORT });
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
    const f = shim(store.env);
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

test("T2 #3997 M1: a subscription turn is never handed to the native executor as an egress or front row", () => {
  const native = require("./rust-chat-native.cjs");
  const t = { providers: true, egressGate: true, turnFenceCap: true, providerId: "claude-cli", defaultProviderId: "default",
    machine: false, chatgpt: false, external: true, routingCloudRow: false };
  assert.equal(native.egressRow(t), true, "the same facts without the flag would be an egress row");
  assert.equal(native.egressRow({ ...t, cliTurn: true }), false);
  assert.equal(native.frontRow({ ...t, cliTurn: true }), false);
});

test('the ChatGPT row names its program to the front and speaks of ChatGPT; the Claude row is unchanged', async () => {
  let frames = TURN;
  let status = 200;
  const store = await fakeStore((req, body, res) => { res.writeHead(status); res.end(status === 200 ? sse(frames) : ''); });
  try {
    const f = () => shim(store.env, { providerId: cliTurn.CODEX_PROVIDER_ID });
    const url = 'http://codex-cli.invalid/v1/chat/completions';
    const ask = () => f()(url, { method: 'POST', body: chatBody({ model: 'codex-cli', stream: false }) });
    const r = await ask();
    assert.equal(r.status, 200);
    assert.equal((await r.json()).choices[0].message.content, 'Hello there');
    assert.deepEqual(JSON.parse(store.seen[0].body), { userId: 'user-a', prompt: TYPED, cli: 'codex' });
    for (const [kind, words] of [['usage_limit', /ChatGPT has reached your plan's usage limit/], ['not_signed_in', /ChatGPT is signed out/], ['failed', /ChatGPT stopped: failed/]]) {
      frames = [{ t: 'turn', ev: { type: 'error', kind } }, { t: 'end' }];
      const e = await ask();
      assert.equal(e.status, 502);
      assert.match((await e.json()).error.message, words);
    }
    status = 409;
    assert.match((await (await ask()).json()).error.message, /^Codex is not installed/);
  } finally { store.server.close(); }
});

test('a 409 provider_disabled from the front reads "turned off in Settings", not "not installed"', async () => {
  const store = await fakeStore((req, body, res) => {
    res.writeHead(409, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: 'This sign-in is switched off.', code: 'provider_disabled' }));
  });
  try {
    for (const [id, name] of [[cliTurn.PROVIDER_ID, 'Claude'], [cliTurn.CODEX_PROVIDER_ID, 'ChatGPT']]) {
      const r = await shim(store.env, { providerId: id })(`http://${id}.invalid/v1/chat/completions`, { method: 'POST', body: chatBody({ model: id, stream: false }) });
      assert.equal(r.status, 409);
      const message = (await r.json()).error.message;
      assert.match(message, new RegExp(`^${name} is turned off in Settings`));
      assert.doesNotMatch(message, /not installed/);
    }
  } finally { store.server.close(); }
});

test('#920: an oversized 409 body is capped by readCappedJson and falls back safely', async () => {
  const store = await fakeStore((_req, _body, res) => {
    res.writeHead(409, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ code: 'provider_disabled', pad: 'x'.repeat(32 * 1024) }));
  });
  try {
    const r = await shim(store.env, { providerId: cliTurn.PROVIDER_ID })(`http://${cliTurn.PROVIDER_ID}.invalid/v1/chat/completions`, { method: 'POST', body: chatBody({ model: cliTurn.PROVIDER_ID, stream: false }) });
    assert.equal(r.status, 409);
    const message = (await r.json()).error.message;
    assert.match(message, /^Claude Code is not installed/);
  } finally { store.server.close(); }
});

test('each reserved id answers its own never-stored row; no other id is a subscription', () => {
  const registry = createProviderRegistry({ PROVIDERS: [{ id: 'codex-cli', baseUrl: 'https://stored.example/v1', apiKey: 'k' }], DEFAULT_PROVIDER_ID: 'local' });
  const row = registry.getProvider('codex-cli');
  assert.equal(row.baseUrl, 'http://codex-cli.invalid/v1');
  assert.equal(row.apiKey, '');
  assert.equal(row.external, true);
  assert.equal(row.shared, false);
  assert.equal(cliTurn.cliTurnId(row), 'codex-cli');
  assert.equal(cliTurn.subscriptionName(row), 'ChatGPT subscription');
  assert.equal(cliTurn.subscriptionName(cliTurn.providerRow(cliTurn.PROVIDER_ID)), 'Claude subscription');
  for (const id of ['chatgpt', 'constructor', '__proto__', 'codex', '', undefined, null]) {
    assert.equal(cliTurn.providerRow(id), null, id);
    assert.equal(cliTurn.isCliTurnProvider({ id, kind: id }), false, id);
  }
});

test('the picked model is named in the turn, the row id is not, and one the account lacks says so', async () => {
  let status = 200, answer = sse(TURN);
  const store = await fakeStore((req, body, res) => { res.writeHead(status, { 'content-type': status === 200 ? 'text/event-stream' : 'application/json' }); res.end(answer); });
  try {
    const ask = (extra) => shim(store.env, extra)(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
    for (const extra of [{ model: 'opus' }, { model: 'claude-cli' }, {}, { providerId: 'codex-cli', model: 'gpt-6-sol' }]) await (await ask(extra)).text();
    assert.deepEqual(store.seen.map((r) => JSON.parse(r.body).model), ['opus', undefined, undefined, 'gpt-6-sol']);
    status = 409; answer = JSON.stringify({ error: 'x', code: 'chat_model_unavailable' });
    const r = await ask({ model: 'gone' });
    assert.equal(r.status, 409);
    assert.match((await r.json()).error.message, /does not offer the model picked/);
    answer = JSON.stringify({ error: 'x', code: 'not_signed_in' });
    const out = await ask({ model: 'opus' });
    assert.equal((await out.json()).error.message, 'Claude is signed out. Sign in again in Settings → Providers.');
  } finally { store.server.close(); }
});

test('the model the program says it runs is handed on once, before any text; an unshowable one is not', async () => {
  for (const [model, want] of [['claude-opus-5-5', ['claude-opus-5-5']], ['', []], [7, []], ['x\u0000y', []], ['m'.repeat(81), []]]) {
    const store = await fakeStore((req, body, res) => {
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.end(sse([{ t: 'turn', ev: { type: 'init', model } }, ...TURN.slice(1)]));
    });
    try {
      const heard = [];
      const r = await shim(store.env, { onModel: (m) => heard.push(m) })(`${cliTurn.BASE_URL}/chat/completions`, { method: 'POST', body: chatBody() });
      assert.match(await r.text(), /Hello /);
      assert.deepEqual(heard, want, JSON.stringify(model));
    } finally { store.server.close(); }
  }
});

test('who answers: the account by name, its model only when known, nobody for another provider', () => {
  assert.deepEqual(cliTurn.answeredBy(cliTurn.providerRow('codex-cli')), { kind: 'account', label: 'ChatGPT', provider: 'codex-cli' });
  assert.deepEqual(cliTurn.answeredBy(cliTurn.providerRow('claude-cli'), 'claude-opus-5-5'), { kind: 'account', label: 'Claude', provider: 'claude-cli', model: 'claude-opus-5-5' });
  assert.equal(cliTurn.answeredBy({ id: 'default' }), null);
});
