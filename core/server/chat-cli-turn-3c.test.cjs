'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}

// Sign-in slice 3c through the chat handler: a chat on the account's Claude subscription row sends only the message
// the person typed, to the Rust front's internal turn path, never to a provider URL; a Diary chat on it sends nothing
// anywhere. Synthetic only: a fake internal store listener stands in for the Rust front.

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const cliTurn = require('./cli-turn-client.cjs');

const TOKEN = 'synthetic-store-token-0123456789abcdef';

async function fakeStore(t, pieces = ['from claude'], { frames = null, refusal = null } = {}) {
  const seen = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => { body += c; });
    req.on('end', () => {
      seen.push({ url: req.url, body });
      if (refusal) { res.writeHead(409, { 'content-type': 'application/json' }); res.end(JSON.stringify(refusal)); return; }
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.end((frames ?? ['{"t":"turn","ev":{"type":"init","model":"claude-opus-5-5"}}', ...pieces.map((text) => JSON.stringify({ t: 'turn', ev: { type: 'text', text } })), '{"t":"turn","ev":{"type":"result","usage":{}}}', '{"t":"end"}']).map((d) => `data: ${d}\n\n`).join(''));
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const saved = { port: process.env.NOEVIA_PROJECT_STORE_PORT, token: process.env.NOEVIA_PROJECT_STORE_TOKEN };
  process.env.NOEVIA_PROJECT_STORE_PORT = String(server.address().port);
  process.env.NOEVIA_PROJECT_STORE_TOKEN = TOKEN;
  t.after(() => {
    server.close();
    for (const [k, v] of [['NOEVIA_PROJECT_STORE_PORT', saved.port], ['NOEVIA_PROJECT_STORE_TOKEN', saved.token]]) {
      if (v === undefined) delete process.env[k]; else process.env[k] = v;
    }
  });
  return seen;
}

async function run(t, body, extra = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-cli-turn-3c-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const events = [], res = new EventEmitter(), replies = [];
  res.writeHead = () => {}; res.write = (line) => { try { events.push(JSON.parse(line.slice(6))); } catch { events.push(line); } }; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const requests = [];
  const fetch = async (url, init) => { requests.push({ url: String(url), body: init?.body }); throw new Error('a provider URL was fetched'); };
  const project = { id: 'fixture-project', name: 'Synthetic', model: 'claude-cli', provider: 'claude-cli', routing: 'manual', assets: [], files: [], ...extra.project };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, props: async () => ({ ok: false, status: 404 }), health: async () => ({ ok: true, body: { all_models_loaded: [] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => project, getProvider: (id) => (cliTurn.providerRow(id) ? { ...cliTurn.providerRow(id), capabilities: {} } : { id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}),
    autoRoles: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [],
    missingRoles: () => [], staleRolesError: () => null, lastLoadedModel: () => null,
    skillsIndexFor: () => [], visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: ['core'], CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: [], dropped: [], routes: [] }), isWriteTool: () => false, allToolboxes: () => [],
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: (r, status, payload) => { replies.push({ status, payload }); }, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    ...extra.deps,
    grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {}, executeToolCall: async () => 'unused', awaitApproval: async () => 'decline',
  });
  await handleChat({ headers: { cookie: 'cowork_session=synthetic' } }, res, { projectId: project.id, chatId: 'fixture-chat', message: 'What I typed for Claude', ...body }, extra.authn || { user: { id: 'synthetic-user' } });
  return { events, requests, replies };
}

test('a chat on the Claude subscription row sends only the typed message to the internal turn path', async (t) => {
  const seen = await fakeStore(t);
  const r = await run(t, {});
  assert.equal(r.requests.length, 0, `no provider URL was fetched: ${JSON.stringify(r.requests)}`);
  assert.equal(seen.length, 1, JSON.stringify(r.replies));
  assert.equal(seen[0].url, '/v1/cli/turn');
  const sent = JSON.parse(seen[0].body);
  assert.deepEqual(Object.keys(sent).sort(), ['chatId', 'prompt', 'userId']);
  assert.equal(sent.chatId, 'fixture-chat', 'the chat the front looks up');
  assert.equal(sent.prompt, 'What I typed for Claude');
  assert.equal(sent.userId, 'synthetic-user');
  assert.ok(JSON.stringify(r.events).includes('from claude'), JSON.stringify(r.events).slice(0, 400));
});

test('a Diary chat, or the Diary project, on the Claude subscription row sends nothing anywhere', async (t) => {
  const seen = await fakeStore(t);
  for (const [label, body, extra] of [
    ['diary space', { spaceId: 'diary' }, {}],
    ['diary project', {}, { project: { id: require('./diary-extras.cjs').PROJECT_ID } }],
  ]) {
    const r = await run(t, body, extra);
    assert.equal(seen.length, 0, `${label}: nothing reached Claude`);
    assert.equal(r.requests.length, 0, `${label}: no provider URL was fetched`);
    assert.ok(!JSON.stringify(r.events).includes('from claude'), `${label}: no answer from Claude`);
  }
});

test('T2 #3997 H1: a device or service token turn on the Claude subscription row is refused and sends nothing', async (t) => {
  const seen = await fakeStore(t);
  for (const device of [{ id: 'synthetic-grant', clientName: 'Synthetic' }, { id: 'service', clientName: 'service' }]) {
    const r = await run(t, {}, { authn: { user: { id: 'synthetic-user', role: 'member' }, device } });
    assert.equal(seen.length, 0, `${device.id}: nothing reached Claude`);
    assert.equal(r.requests.length, 0, `${device.id}: no provider URL was fetched`);
    assert.ok(r.replies.some((x) => x.status === 403), `${device.id}: ${JSON.stringify(r.replies)}`);
  }
});

test('T2 #3997 H2: earlier turns never reach the CLI, compaction is refused, and the browser session cookie goes with the turn', async (t) => {
  const seen = await fakeStore(t);
  const history = [
    { role: 'user', content: 'EARLIER-QUESTION-SECRET' },
    { role: 'assistant', content: 'EARLIER-ANSWER-SECRET' },
  ];
  const r = await run(t, { history });
  assert.equal(seen.length, 1, JSON.stringify(r.replies));
  assert.deepEqual(JSON.parse(seen[0].body), { userId: 'synthetic-user', chatId: 'fixture-chat', prompt: 'What I typed for Claude' });
  assert.ok(!seen[0].body.includes('EARLIER'), seen[0].body);
  const compact = await run(t, { compactOnly: true, message: '', history });
  assert.equal(seen.length, 1, 'compaction sent nothing');
  assert.ok(compact.replies.some((x) => x.status >= 400), JSON.stringify(compact.replies));
});

test('a chat on the ChatGPT subscription row sends only the typed message, names codex, and refuses like the Claude row', async (t) => {
  const seen = await fakeStore(t);
  const codex = { project: { model: 'codex-cli', provider: 'codex-cli' } };
  const history = [{ role: 'user', content: 'EARLIER-QUESTION-SECRET' }, { role: 'assistant', content: 'EARLIER-ANSWER-SECRET' }];
  const r = await run(t, { history }, codex);
  assert.equal(r.requests.length, 0, `no provider URL was fetched: ${JSON.stringify(r.requests)}`);
  assert.equal(seen.length, 1, JSON.stringify(r.replies));
  assert.deepEqual(JSON.parse(seen[0].body), { userId: 'synthetic-user', chatId: 'fixture-chat', prompt: 'What I typed for Claude', cli: 'codex' });
  const device = await run(t, {}, { ...codex, authn: { user: { id: 'synthetic-user', role: 'member' }, device: { id: 'service', clientName: 'service' } } });
  const diary = await run(t, { spaceId: 'diary' }, codex);
  const compact = await run(t, { compactOnly: true, message: '', history }, codex);
  assert.equal(seen.length, 1, 'nothing else reached ChatGPT');
  assert.ok(device.replies.some((x) => x.status === 403 && /ChatGPT subscription/.test(x.payload.error)), JSON.stringify(device.replies));
  assert.ok(compact.replies.some((x) => x.status === 409 && /ChatGPT subscription/.test(x.payload.error)), JSON.stringify(compact.replies));
  assert.equal(diary.requests.length, 0);
});

test('a Diary chat on the Gemini subscription row sends nothing anywhere', async (t) => {
  const seen = await fakeStore(t);
  const gemini = { project: { model: 'gemini-cli', provider: 'gemini-cli' } };
  const sent = await run(t, {}, gemini);
  assert.equal(seen.length, 1, JSON.stringify(sent.replies));
  assert.deepEqual(JSON.parse(seen[0].body), { userId: 'synthetic-user', chatId: 'fixture-chat', prompt: 'What I typed for Claude', cli: 'agy' });
  for (const [label, body, over] of [
    ['diary space', { spaceId: 'diary' }, gemini],
    ['diary project', {}, { project: { ...gemini.project, id: require('./diary-extras.cjs').PROJECT_ID } }],
  ]) {
    const r = await run(t, body, over);
    assert.equal(seen.length, 1, `${label}: nothing reached Gemini`);
    assert.equal(r.requests.length, 0, `${label}: no provider URL was fetched`);
  }
});


test('a model saved in the project goes with the turn; the row id saved there is the default and is not sent', async (t) => {
  const seen = await fakeStore(t);
  await run(t, {}, { project: { model: 'opus' } });
  await run(t, {}, { project: { model: 'claude-cli' } });
  assert.deepEqual(seen.map((s) => JSON.parse(s.body).model), ['opus', undefined]);
});

test("the answer reaches the page byte for byte (the server's receipt is for these bytes)", async (t) => {
  const pieces = ['  \n# Tïtle\r\n', '\u{1F98A} `<b>x</b>` ', '<think>not thinking</think>\n', '```js\nlet a = "\\n";\n```\n\n', ' end \n'];
  await fakeStore(t, pieces);
  const r = await run(t, {});
  const shown = r.events.filter((e) => e.type === 'delta').map((e) => e.text).join('');
  assert.equal(shown, pieces.join(''));
});

test('the page hears which account and model answers, and gets no memory figures of the home model', async (t) => {
  await fakeStore(t);
  const r = await run(t, {});
  assert.deepEqual(r.events.find((e) => e.type === 'meta')?.answeredBy, { kind: 'account', label: 'Claude', provider: 'claude-cli' });
  const named = r.events.findIndex((e) => e.type === 'answered_by');
  assert.deepEqual(r.events[named]?.answeredBy, { kind: 'account', label: 'Claude', provider: 'claude-cli', model: 'claude-opus-5-5' });
  assert.ok(named < r.events.findIndex((e) => e.type === 'delta'), 'the name comes before the text');
  assert.deepEqual(r.events.filter((e) => e.type === 'context'), []);
});

test('a turn that failed is said in the account\'s own words, without "model stream" or "backend"', async (t) => {
  for (const [kind, words] of [['failed', 'Claude could not answer. Try again in a moment, or pick another model.'], ['usage_limit', "Claude has reached your plan's usage limit. Try again later."]]) {
    await fakeStore(t, undefined, { frames: [JSON.stringify({ t: 'turn', ev: { type: 'error', kind } }), '{"t":"end"}'] });
    const r = await run(t, {});
    assert.deepEqual(r.events.filter((e) => e.type === 'error').map((e) => e.text), [words]);
    assert.deepEqual(r.events.filter((e) => e.type === 'error').map((e) => [e.code, e.account]), [kind === 'usage_limit' ? ['sign_in_limit', 'Claude'] : [undefined, undefined]], 'what the page needs to say it in every language');
  }
  await fakeStore(t, undefined, { refusal: { code: 'not_signed_in' } });
  const r = await run(t, {});
  assert.deepEqual(r.events.filter((e) => e.type === 'error').map((e) => e.text), ['Claude is signed out. Sign in again in Settings → Providers.']);
});
