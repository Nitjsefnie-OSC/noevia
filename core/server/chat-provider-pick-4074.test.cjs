'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// noevia#4074: a plain (non-project) chat picks a subscription's or provider's model, `{ source, model, effort }`, and
// the turn takes the project provider's path or is refused. Through the real bridge, chat handler and provider registry, with a stub API
// provider (a synthetic fetch) and a stub subscription (a fake internal store standing in for the Rust front).
// Synthetic only; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), http = require('node:http'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createProviderRegistry } = require('./providers.cjs');
const choice = require('./chat-model-choice.cjs');
const { HINTS } = require('./reasoning-effort.cjs');
const turn = require('./rust-chat-turn.cjs');

const SECRET = 'synthetic-front-secret-0123456789abcdef';
const STORE_TOKEN = 'synthetic-store-token-0123456789abcdef';
const DEFAULT_ROW = { id: 'default', label: 'Local', baseUrl: 'http://engine.invalid' };
// Each account's request-scoped view: shared rows and its own private ones (workspace.cjs).
const SHARED_ROW = { id: 'team', label: 'Team', baseUrl: 'https://team.invalid/v1', apiKey: 'sk-synthetic-team', shared: true };
const ROWS = {
  alice: [DEFAULT_ROW, SHARED_ROW,
    { id: 'alice-api', label: 'Alice API', baseUrl: 'https://alice.invalid/v1', apiKey: 'sk-synthetic-alice' },
    { id: 'alice-lan', label: 'Alice LAN endpoint', baseUrl: 'http://lan.invalid:11434/v1' },
    { id: 'alice-loop', label: 'Alice loopback', baseUrl: 'http://127.0.0.1:11434/v1' },
    { id: 'alice-ext', label: 'Alice hosted', baseUrl: 'https://ext.invalid/v1', apiKey: 'sk-synthetic-ext', external: true },
    { id: 'alice-box', label: 'Alice machine', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } },
    // The row an Inference machine builds (chat-machines.cjs): its id is machine:<machine id>.
    { id: 'machine:box', label: 'Box model\u2019s machine', baseUrl: 'http://box.invalid:8080/v1', machine: { id: 'box', name: 'Box' } },
    { id: 'alice-off', label: 'Alice off', baseUrl: 'https://off.invalid/v1', apiKey: 'sk-synthetic-off', enabled: false },
    { id: 'alice-gpt', label: 'ChatGPT', kind: 'chatgpt-oauth', baseUrl: 'https://chatgpt.invalid', shared: false, external: true }],
  bob: [DEFAULT_ROW, SHARED_ROW, { id: 'bob-api', label: 'Bob API', baseUrl: 'https://bob.invalid/v1', apiKey: 'sk-synthetic-bob' }],
};
const CATALOGUE = [{ name: 'synthetic-loaded' }, { name: 'synthetic-fast' }, { name: 'synthetic-smart' }];

function relayed(user, { service = false, choiceHeader = true } = {}) {
  const headers = { 'x-noevia-store-token': SECRET, [turn.USER_HEADER]: user, cookie: 'cowork_session=synthetic' };
  if (choiceHeader) headers[turn.CHOICE_HEADER] = '1';
  if (service) headers[turn.SERVICE_HEADER] = '1';
  const req = { method: 'POST', url: turn.TURN_PATH, socket: { remoteAddress: '127.0.0.1' }, headers };
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: () => {} }).accept(req, {}), 'turn');
  return req;
}

/** The fake internal store: records each subscription turn and answers with `frames` (or `status`). */
async function fakeStore(t, { status = 200, events = [{ type: 'text', text: 'from the subscription' }, { type: 'result', usage: {} }] } = {}) {
  const seen = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => { body += c; });
    req.on('end', () => {
      seen.push({ url: req.url, body: JSON.parse(body), cookie: req.headers.cookie });
      res.writeHead(status, { 'content-type': 'text/event-stream' });
      res.end(status === 200 ? [...events.map((ev) => `data: ${JSON.stringify({ t: 'turn', ev })}`), 'data: {"t":"end"}'].map((d) => `${d}\n\n`).join('') : '');
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const saved = { port: process.env.NOEVIA_PROJECT_STORE_PORT, token: process.env.NOEVIA_PROJECT_STORE_TOKEN };
  process.env.NOEVIA_PROJECT_STORE_PORT = String(server.address().port);
  process.env.NOEVIA_PROJECT_STORE_TOKEN = STORE_TOKEN;
  t.after(() => {
    server.close();
    for (const [k, v] of [['NOEVIA_PROJECT_STORE_PORT', saved.port], ['NOEVIA_PROJECT_STORE_TOKEN', saved.token]]) {
      if (v === undefined) delete process.env[k]; else process.env[k] = v;
    }
  });
  return seen;
}

/** One plain-chat turn (no project) of `user`, on the picked `model`. */
async function send(t, { user = 'alice', source, model, body = {}, device, req, chatgpt = 'connected', roles = null, deps = {}, stored, marked } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-provider-pick-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const replies = [], upstream = [];
  if (typeof marked === 'function') await marked(dir);
  else if (marked) require('./diary-scope.cjs').markDiaryTouched(dir, marked === true ? 'fixture-chat' : marked);
  const fetch = async (url, init) => {
    upstream.push({ url: String(url), authorization: init?.headers?.Authorization, body: init?.body ? JSON.parse(init.body) : null });
    const sse = 'data: {"choices":[{"index":0,"delta":{"content":"from the provider"}}]}\n\ndata: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n';
    return new Response(sse, { status: 200, headers: { 'content-type': 'text/event-stream' } });
  };
  const res = new EventEmitter(); res.writeHead = () => {}; res.write = (c) => { replies.push({ sse: String(c) }); }; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const registry = createProviderRegistry({ PROVIDERS: ROWS[user], DEFAULT_PROVIDER_ID: 'default' });
  const chatgptAsked = [];
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synthetic-smart', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => true },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: user, dir, assetDir: () => '/synthetic-only', ...(stored ? { transcripts: { read: async () => stored() } } : {}) }),
    getProject: () => null, skillsIndexFor: () => [], getProvider: registry.getProvider, providerHeaders: registry.providerHeaders, autoRoles: () => roles,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => false,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({ authn: { user: { id: user, role: 'member' } }, workspace: { userId: user } }) },
    resolveTools: () => ({ tools: [], dropped: [] }), isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (r) => ({ text: String(r) }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-loaded', classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => CATALOGUE, modelsInstalled: async () => CATALOGUE, missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {}, executeToolCall: async () => '',
    chatgptEnabled: () => true,
    chatgptOAuth: { status: (owner) => { chatgptAsked.push(owner); return { state: chatgpt }; }, fetchFor: () => fetch },
    json: (_res, status, payload) => { replies.push({ status, body: payload }); },
    ...deps,
  });
  const request = req || relayed(user);
  await handleChat(request, res, { chatId: 'fixture-chat', message: 'What I typed', history: [{ role: 'user', content: 'EARLIER-QUESTION' }, { role: 'assistant', content: 'EARLIER-ANSWER' }], source, model, routing: 'manual', ...body },
    { user: { id: user, role: 'member' }, ...(device ? { device } : {}) });
  const sse = replies.map((r) => r.sse || '').join('');
  return { replies, upstream, sse, chatgptAsked, refusal: replies.find((r) => r.status >= 400) };
}

const completions = (r) => r.upstream.filter((u) => /\/chat\/completions$/.test(u.url));

test('parse reads source, model and effort, and refuses anything else', () => {
  const pick = (source, model, extra = {}) => choice.parse({ source, model, ...extra });
  assert.deepEqual(pick('provider:alice-api', 'vendor/model-1:free'), { kind: 'manual', model: 'vendor/model-1:free', pick: { cli: false, rowId: 'alice-api' } });
  assert.deepEqual(pick('cli:claude-cli', 'claude-cli', { effort: 'high', routing: 'manual' }),
    { kind: 'manual', model: 'claude-cli', pick: { cli: true, rowId: 'claude-cli' }, effort: 'high' });
  assert.deepEqual(pick('local', 'synthetic-loaded'), { kind: 'manual', model: 'synthetic-loaded' });
  assert.deepEqual(choice.parse({ effort: 'low' }), { kind: 'inherit', model: null, effort: 'low' });
  assert.deepEqual(choice.parse({ routing: 'auto', effort: 'default' }), { kind: 'auto', model: null, effort: 'default' });
  for (const bad of [
    { source: 'provider:', model: 'm' }, { source: 'alice-api', model: 'm' }, { source: 'other:alice-api', model: 'm' },
    { source: 'provider:a b', model: 'm' }, { source: 'provider:.', model: 'm' }, { source: 'provider:a..b', model: 'm' },
    { source: `provider:${'r'.repeat(65)}`, model: 'm' }, { source: 7, model: 'm' }, { source: 'provider:a' },
    { source: 'provider:a', model: 'm', routing: 'auto' }, { source: 'provider:a', model: '../x' }, { source: 'provider:a', model: 'a//x' },
    { source: 'provider:a', model: '/m' }, { source: 'provider:a', model: 'http://x' }, { source: 'provider:a', model: 'm?x' },
    { source: 'provider:a', model: 'm'.repeat(129) }, { effort: 'medium' }, { effort: 1 }, { source: 'provider:a', model: 'm', effort: 'max' },
  ]) assert.equal(choice.parse(bad).kind, 'invalid', JSON.stringify(bad));
});

test('a plain chat on a stub API provider sends the turn to that provider, with its key and the model', async (t) => {
  for (const [row, url, key] of [['alice-api', 'https://alice.invalid/v1', 'sk-synthetic-alice'], ['team', 'https://team.invalid/v1', 'sk-synthetic-team'], ['alice-lan', 'http://lan.invalid:11434/v1', undefined]]) {
    const r = await send(t, { source: `provider:${row}`, model: 'vendor/model-1' });
    assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
    assert.ok(completions(r).length >= 1, `${row}: ${JSON.stringify(r.upstream.map((u) => u.url))}`);
    for (const u of completions(r)) {
      assert.ok(u.url.startsWith(url), `${row}: ${u.url}`);
      assert.equal(u.authorization, key && `Bearer ${key}`, row);
      assert.equal(u.body.model, 'vendor/model-1', row);
    }
    assert.ok(r.upstream.every((u) => !u.url.startsWith(DEFAULT_ROW.baseUrl)), `${row}: nothing went to the engine`);
    assert.ok(r.sse.includes('from the provider'), r.sse.slice(0, 400));
  }
});

test('a plain chat on a stub subscription sends only the typed message to the internal turn path', async (t) => {
  const seen = await fakeStore(t);
  for (const [row, cli] of [['claude-cli', {}], ['codex-cli', { cli: 'codex' }]]) {
    seen.length = 0;
    const r = await send(t, { source: `cli:${row}`, model: row });
    assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
    assert.equal(r.upstream.length, 0, `no provider URL was fetched: ${JSON.stringify(r.upstream)}`);
    assert.equal(seen.length, 1);
    assert.equal(seen[0].url, '/v1/cli/turn');
    assert.deepEqual(seen[0].body, { userId: 'alice', chatId: 'fixture-chat', prompt: 'What I typed', ...cli });
    assert.equal(seen[0].cookie, 'cowork_session=synthetic');
    assert.ok(r.sse.includes('from the subscription'), r.sse.slice(0, 400));
  }
});

test('a model picked from a subscription goes to the internal turn path; its row id is the default and is not sent', async (t) => {
  const seen = await fakeStore(t);
  for (const [row, model, sent] of [['claude-cli', 'opus', { model: 'opus' }], ['codex-cli', 'gpt-6-sol', { cli: 'codex', model: 'gpt-6-sol' }], ['claude-cli', 'claude-cli', {}]]) {
    seen.length = 0;
    const r = await send(t, { source: `cli:${row}`, model, body: { effort: 'high' } });
    assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
    assert.equal(seen.length, 1);
    assert.deepEqual(seen[0].body, { userId: 'alice', chatId: 'fixture-chat', prompt: 'What I typed', ...sent }, `${row} ${model}`);
  }
});

test('a signed-out account is refused: the runner for a subscription, the sign-in for ChatGPT', async (t) => {
  const seen = await fakeStore(t, { events: [{ type: 'error', kind: 'not_signed_in' }] });
  const claude = await send(t, { source: 'cli:claude-cli', model: 'claude-cli' });
  assert.equal(seen.length, 1);
  assert.match(claude.sse, /Claude is signed out/);
  assert.equal(claude.upstream.length, 0, 'no other model answers in its place');
  const gpt = await send(t, { source: 'provider:alice-gpt', model: 'synthetic-gpt', chatgpt: 'disconnected' });
  assert.equal(gpt.refusal?.status, 409, JSON.stringify(gpt.replies));
  assert.match(gpt.refusal.body.error, /not connected/);
  assert.equal(gpt.upstream.length, 0);
  assert.deepEqual(gpt.chatgptAsked, ['alice'], 'only the asking account\'s sign-in is read');
});

test('with cliTurns off the front answers 404 and the chat says turns are off', async (t) => {
  const seen = await fakeStore(t, { status: 404 });
  const r = await send(t, { source: 'cli:claude-cli', model: 'claude-cli' });
  assert.equal(seen.length, 1);
  assert.match(r.sse, /turned off on this server/);
  assert.equal(r.upstream.length, 0);
});

test('account isolation: another account\'s row, a row that is gone and the engine row are refused and nothing is sent', async (t) => {
  const seen = await fakeStore(t);
  for (const [user, row] of [['alice', 'bob-api'], ['bob', 'alice-api'], ['bob', 'alice-gpt'], ['alice', 'vanished'], ['alice', 'default'], ['alice', 'lemonade']]) {
    const r = await send(t, { user, source: `provider:${row}`, model: 'vendor/model-1', roles: { fast: 'synthetic-fast', smart: 'synthetic-smart' } });
    assert.equal(r.refusal?.status, 409, `${user} ${row}: ${JSON.stringify(r.replies)}`);
    assert.equal(r.upstream.length, 0, `${user} ${row}: ${JSON.stringify(r.upstream)}`);
    assert.ok(!r.sse.includes('"type":"meta"'), `${user} ${row}: no Auto turn in its place`);
  }
  assert.equal(seen.length, 0);
  // Its own row and the shared one still answer.
  assert.equal((await send(t, { user: 'bob', source: 'provider:bob-api', model: 'm' })).refusal, undefined);
});

test('a turned-off row, a malformed pick and a Diary chat send nothing', async (t) => {
  const seen = await fakeStore(t);
  const off = await send(t, { source: 'provider:alice-off', model: 'm' });
  assert.equal(off.refusal?.status, 409, JSON.stringify(off.replies));
  assert.match(off.refusal.body.error, /turned off/);
  const bad = await send(t, { source: 'provider:alice-api', model: '../x' });
  assert.equal(bad.refusal?.status, 400, JSON.stringify(bad.replies));
  assert.equal(bad.refusal.body.code, choice.INVALID_CODE);
  for (const [source, model] of [['provider:alice-api', 'm'], ['cli:claude-cli', 'claude-cli']]) {
    const diary = await send(t, { source, model, body: { spaceId: 'diary' } });
    assert.equal(diary.refusal?.status, 409, `${model}: ${JSON.stringify(diary.replies)}`);
    assert.equal(diary.refusal.body.error, choice.PICK_DIARY_TEXT);
    assert.equal(diary.upstream.length, 0, model);
  }
  assert.equal(off.upstream.length + bad.upstream.length, 0);
  assert.equal(seen.length, 0);
});

const PICKS = [['provider:alice-api', 'm'], ['provider:alice-lan', 'm'], ['cli:claude-cli', 'claude-cli']];

/** Nothing was sent anywhere and the Diary sentence was the answer. */
function assertDiaryRefused(r, label, text = choice.PICK_DIARY_TEXT) {
  assert.equal(r.refusal?.status, 409, `${label}: ${JSON.stringify(r.replies)}`);
  assert.equal(r.refusal.body.error, text, label);
  assert.equal(r.upstream.length, 0, `${label}: ${JSON.stringify(r.upstream)}`);
}

test('Diary extras refuse a pick, asked for by the space or by the project', async (t) => {
  const seen = await fakeStore(t);
  const { PROJECT_ID } = require('./diary-extras.cjs');
  const deps = { getProject: (id) => (id === PROJECT_ID ? { id: PROJECT_ID, name: 'Diary extras', files: [], chats: [] } : null) };
  for (const body of [{ spaceId: 'diary-extras', extrasEnabled: true, sessionId: 's1' }, { projectId: PROJECT_ID }, { spaceId: 'free', projectId: PROJECT_ID }]) {
    for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body, deps }), `${source} ${JSON.stringify(body)}`);
  }
  assert.equal(seen.length, 0);
});

// What the web client really sends back (web/src/shared/applied-writes.ts modelHistory): a Diary reply is plain assistant
// text, the tool call is in the stored transcript only.
const PLAIN_HISTORY = [{ role: 'user', content: 'what did I write?' }, { role: 'assistant', content: 'DIARY-SUMMARY: you wrote about the harbour.' }];
const STORED_DIARY_TRANSCRIPT = () => ({ history: [{ role: 'user', content: 'what did I write?' },
  { role: 'assistant', content: 'DIARY-SUMMARY: you wrote about the harbour.', toolCalls: [{ name: 'diary_search', status: 'done', result: 'DIARY-SUMMARY' }] }] });

test('a chat that read the Diary refuses a pick, whatever shape its history comes back in', async (t) => {
  const seen = await fakeStore(t);
  // The request holds only plain text: the stored transcript or the chat's mark each refuse.
  for (const [label, extra] of [['stored transcript', { stored: STORED_DIARY_TRANSCRIPT }], ['sticky mark', { marked: true }]]) {
    for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body: { history: PLAIN_HISTORY }, ...extra }), `${label} ${source}`, choice.PICK_DIARY_CHAT_TEXT);
  }
  // A history that carries the call itself (a client replaying its tool rows or toolCalls) refuses too.
  for (const history of [[...PLAIN_HISTORY, { role: 'tool', name: 'diary_search', content: 'DIARY-SUMMARY' }],
    [{ role: 'assistant', content: 'x', toolCalls: [{ name: 'noevia_diary__diary_search' }] }]]) {
    for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body: { history } }), `${source} ${JSON.stringify(history).slice(0, 60)}`, choice.PICK_DIARY_CHAT_TEXT);
  }
  // A chat with no id is keyed by its space: the mark a Diary tool left there refuses a pick on the next such turn.
  for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, marked: 'free', body: { chatId: undefined, spaceId: 'free', history: PLAIN_HISTORY } }), `${source} no chat id`, choice.PICK_DIARY_CHAT_TEXT);
  assert.equal(seen.length, 0);
  // Only the row an Inference machine builds is on the owner's network for the Diary. A stored row that merely carries a `machine`
  // field (id not machine:<id>) is a custom row: a chat that read the Diary is refused on it.
  const box = await send(t, { source: 'provider:alice-box', model: 'm', body: { history: PLAIN_HISTORY }, stored: STORED_DIARY_TRANSCRIPT });
  assert.equal(box.refusal?.status, 409, JSON.stringify(box.replies).slice(0, 300));
  assert.match(box.refusal.body.error, /Diary chats only use the built-in model or your Inference machines/);
  assert.equal(completions(box).length, 0, 'nothing was sent');
  // Controls: the same chat still answers on this box, and a chat whose transcript holds no Diary call may pick.
  assert.equal((await send(t, { source: 'local', model: 'synthetic-loaded', body: { history: PLAIN_HISTORY }, stored: STORED_DIARY_TRANSCRIPT })).refusal, undefined);
  const clean = await send(t, { source: 'provider:alice-api', model: 'm', body: { history: PLAIN_HISTORY }, stored: () => ({ history: PLAIN_HISTORY }) });
  assert.equal(clean.refusal, undefined, JSON.stringify(clean.refusal));
  assert.ok(completions(clean).length >= 1);
});

// noevia#4670: the mark a file tool leaves, through the real executor. Made-up places.
const FILE_READ = (at) => async (dir) => {
  const boxes = require('./toolboxes.cjs').createToolboxes({ workspace: () => ({ dir }), serverRemote: () => false, executeMcp: async () => 'made-up text',
    storageConnection: () => ({ kind: 'nextcloud', baseUrl: 'https://cloud.example/remote.php/dav/files/qa', corpusRoot: 'Papers/Diary' }) });
  assert.equal(await boxes.executeToolCall(null, 'nc_webdav_read_file', JSON.stringify({ path: at }), null, undefined, {}, { chatKey: 'fixture-chat', routes: new Map([['nc_webdav_read_file', 'nc']]) }), 'made-up text');
};
const STORED_FILE_CALL = () => ({ history: [{ role: 'user', content: 'read it' }, { role: 'assistant', content: 'made-up answer', toolCalls: [{ name: 'nc_webdav_read_file', status: 'done' }] }] });

test('a chat whose file tool read the Diary folder stays on this server, whatever a page or a second device sends along', async (t) => {
  const seen = await fakeStore(t);
  const inside = FILE_READ('Papers/Diary/a.md'), beside = FILE_READ('Papers/Work/a.md');
  // Each turn has a handler and a workspace of its own: all it knows of the call is what is on disk. The transcript names a
  // file tool only, and the page sends plain text (a reload) or nothing (another device).
  for (const history of [PLAIN_HISTORY, []]) {
    for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, marked: inside, stored: STORED_FILE_CALL, body: { history } }), source, choice.PICK_DIARY_CHAT_TEXT);
  }
  assert.equal(seen.length, 0);
  // Cloud routing keeps it here too.
  const routingModes = { enabled: () => true, settings: () => ({ mode: 'cloud', whenSensitive: 'local', cloud: { providerId: 'alice-ext', fast: 'cloud-fast', smart: 'cloud-smart' } }),
    sensitivity: async () => ({ flagged: false }), chunkChars: () => 1000, maxChunks: () => 1, log() {}, awaitChoice: async () => ({ choice: 'cloud' }), setChatFlags() {} };
  const routed = async (marked) => completions(await send(t, { roles: { fast: 'synthetic-fast', smart: 'synthetic-smart' }, deps: { routingModes }, marked, stored: STORED_FILE_CALL, body: { routing: 'auto', history: PLAIN_HISTORY } })).map((u) => new URL(u.url).host);
  assert.ok(!(await routed(inside)).includes('ext.invalid'));
  // Controls: after a file beside it the same chat may leave, both ways.
  assert.ok((await routed(beside)).includes('ext.invalid'));
  const clean = await send(t, { source: 'provider:alice-api', model: 'm', marked: beside, stored: STORED_FILE_CALL, body: { history: PLAIN_HISTORY } });
  assert.equal(clean.refusal, undefined, JSON.stringify(clean.refusal));
  assert.ok(completions(clean).length >= 1);
});

test('a chat that cannot be read is refused a pick and a project\'s own provider too, but is not said to have used the Diary', async (t) => {
  const seen = await fakeStore(t);
  const project = { id: 'p1', name: 'P', files: [], chats: [], provider: 'alice-api', model: 'm' };
  const down = { stored: () => { throw new Error('store down'); } };
  const ways = PICKS.map(([source, model]) => [source, { source, model, body: { history: PLAIN_HISTORY }, ...down }]);
  ways.push(['project', { body: { projectId: 'p1', routing: undefined, history: PLAIN_HISTORY }, deps: { getProject: (id) => (id === 'p1' ? project : null) }, ...down }]);
  for (const [label, turn] of ways) {
    const r = await send(t, turn);
    assertDiaryRefused(r, label, 'This chat could not be checked just now, so nothing was sent. Send it again in a moment, or start a new chat.');
    assert.equal(r.refusal.body.code, 'chat_unchecked', label);
  }
  // A Diary call the request itself holds is known, whatever the store says.
  assertDiaryRefused(await send(t, { source: 'cli:claude-cli', model: 'claude-cli', body: { history: [...PLAIN_HISTORY, { role: 'tool', name: 'diary_search', content: 'x' }] }, ...down }), 'a call in the request', choice.PICK_DIARY_CHAT_TEXT);
  assert.equal(seen.length, 0, 'nothing reached a program');
});

test('Cloud routing keeps a chat that read the Diary on this box, and a Diary chat id too', async (t) => {
  const roles = { fast: 'synthetic-fast', smart: 'synthetic-smart' };
  const routingModes = { enabled: () => true, settings: () => ({ mode: 'cloud', whenSensitive: 'local', cloud: { providerId: 'alice-ext', fast: 'cloud-fast', smart: 'cloud-smart' } }),
    sensitivity: async () => ({ flagged: false }), chunkChars: () => 1000, maxChunks: () => 1, log() {}, awaitChoice: async () => ({ choice: 'cloud' }), setChatFlags() {} };
  const turn = (extra) => send(t, { roles, deps: { routingModes }, ...extra, body: { routing: 'auto', history: PLAIN_HISTORY, ...(extra.body || {}) } });
  const where = (r) => completions(r).map((u) => new URL(u.url).host);
  const control = await turn({ stored: () => ({ history: PLAIN_HISTORY }) });
  assert.equal(control.refusal, undefined, JSON.stringify(control.replies).slice(0, 600));
  assert.ok(where(control).includes('ext.invalid'), `control: Cloud routing reaches the cloud provider: ${where(control)}`);
  for (const [label, extra] of [['stored transcript', { stored: STORED_DIARY_TRANSCRIPT }], ['sticky mark', { marked: true }], ['unreadable transcript', { stored: () => { throw new Error('store down'); } }], ['Diary chat id', { body: { chatId: 'diary-abc' } }]]) {
    const r = await turn(extra);
    assert.equal(r.refusal, undefined, `${label}: ${JSON.stringify(r.replies).slice(0, 600)}`);
    assert.ok(r.sse.includes('"routing":{"route":"local","reason":"sensitive-rule"}'), `${label}: held local by the Diary rule: ${r.sse.slice(0, 300)}`);
    assert.ok(!where(r).includes('ext.invalid'), `${label}: stays on this box, went to ${where(r)}`);
  }
});

test('Cloud routing to a subscription row hands on no name, never the leftover one of the project', async (t) => {
  const seen = await fakeStore(t);
  const routingModes = { enabled: () => true, settings: () => ({ mode: 'cloud', whenSensitive: 'local', cloud: { providerId: 'claude-cli', fast: 'cloud-fast', smart: 'cloud-smart' } }),
    sensitivity: async () => ({ flagged: false }), chunkChars: () => 1000, maxChunks: () => 1, log() {}, awaitChoice: async () => ({ choice: 'cloud' }), setChatFlags() {} };
  const project = { id: 'p-auto', name: 'Auto', files: [], chats: [], routing: 'auto', model: 'leftover-local-model' };
  const r = await send(t, { roles: { fast: 'synthetic-fast', smart: 'synthetic-smart' }, deps: { routingModes, getProject: (id) => (id === 'p-auto' ? project : null) }, body: { projectId: 'p-auto', routing: undefined } });
  assert.equal(r.refusal, undefined, JSON.stringify(r.replies).slice(0, 600));
  assert.deepEqual(seen.map((s) => s.body), [{ userId: 'alice', chatId: 'fixture-chat', prompt: 'What I typed' }]);
});

test('a Diary chat context is refused as a Diary scope: by its chat id, or by naming its context project', async (t) => {
  const seen = await fakeStore(t);
  const context = (id) => ({ id, name: 'Chat context', files: [], chats: [], provider: 'alice-ext', model: 'm' });
  const deps = { getProject: (id) => (/^cowork-chat-context-diary[-_]/i.test(id) ? context(id) : null) };
  for (const body of [{ spaceId: 'free', chatId: 'diary-abc' }, { spaceId: 'free', chatId: 'Diary_abc' }, { projectId: 'cowork-chat-context-diary-x' },
    { spaceId: 'free', projectId: 'cowork-chat-context-Diary_x' }]) {
    for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body, deps }), `${source} ${JSON.stringify(body)}`);
  }
  // With no context project present, the chat id alone is the scope.
  for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body: { spaceId: 'free', chatId: 'diary-nothing' } }), `${source} no project`);
  assert.equal(seen.length, 0);
  // No pick: the project's own external provider never gets a Diary scope either (the egress rule).
  for (const body of [{ spaceId: 'free', chatId: 'diary-abc' }, { projectId: 'cowork-chat-context-diary-x' }]) {
    const r = await send(t, { body: { ...body, routing: undefined }, deps });
    assert.equal(r.refusal?.status, 409, `${JSON.stringify(body)}: ${JSON.stringify(r.replies).slice(0, 400)}`);
    assert.match(r.refusal.body.error, /Diary text is never sent to an external provider/, JSON.stringify(body));
    assert.equal(completions(r).length, 0, JSON.stringify(body));
  }
  // A project on a subscription is external too: the egress rule answers a Diary scope and a chat that read the Diary.
  const cliDeps = { getProject: (id) => (/^cowork-chat-context-/i.test(id) ? { ...context(id), provider: 'claude-cli', model: 'claude-cli' } : null) };
  for (const [extra, status, text] of [[{ body: { spaceId: 'free', chatId: 'diary-abc' } }, 409, /never sent to an external provider/], [{ body: { projectId: 'cowork-chat-context-diary-x' } }, 409, /never sent to an external provider/],
    [{ body: { spaceId: 'free', chatId: 'fixture-chat' }, marked: true }, 409, /never sent to an external provider/]]) {
    const r = await send(t, { ...extra, body: { ...extra.body, routing: undefined }, deps: cliDeps });
    assert.equal(r.refusal?.status, status, `${JSON.stringify(extra)}: ${JSON.stringify(r.replies).slice(0, 400)}`);
    assert.match(r.refusal.body.error, text);
  }
  // A chat that has read the Diary sends nothing to a project's own external provider, with no pick.
  const hosted = { getProject: (id) => (id === 'p-hosted' ? { id, name: 'Hosted', files: [], chats: [], provider: 'alice-ext', model: 'm' } : null) };
  for (const [label, extra] of [['stored transcript', { stored: STORED_DIARY_TRANSCRIPT }], ['sticky mark', { marked: true }], ['history call', { body: { history: [{ role: 'tool', name: 'diary_search', content: 'x' }] } }]]) {
    const r = await send(t, { ...extra, body: { projectId: 'p-hosted', routing: undefined, ...(extra.body || {}) }, deps: hosted });
    assert.equal(r.refusal?.status, 409, `${label}: ${JSON.stringify(r.replies).slice(0, 400)}`);
    assert.match(r.refusal.body.error, /Diary text is never sent to an external provider/, label);
    assert.equal(r.upstream.length, 0, `${label}: nothing fetched`);
  }
  const clean = await send(t, { body: { projectId: 'p-hosted', routing: undefined }, deps: hosted, stored: () => ({ history: PLAIN_HISTORY }) });
  assert.equal(clean.refusal, undefined, JSON.stringify(clean.refusal));
  assert.ok(completions(clean).some((u) => u.url.startsWith('https://ext.invalid')), 'control: a chat with no Diary call reaches its project provider');
  // A turn on this box reads no transcript for the Diary rule: only an external provider asks.
  let reads = 0;
  const local = await send(t, { source: 'local', model: 'synthetic-loaded', stored: () => { reads++; return { history: PLAIN_HISTORY }; } });
  assert.equal(local.refusal, undefined, JSON.stringify(local.refusal));
  assert.equal(reads, 0, 'no transcript read on a local turn');
  // A chat that merely has a similar-looking id is an ordinary one.
  const plain = await send(t, { source: 'provider:alice-api', model: 'm', body: { spaceId: 'free', chatId: 'diaries-abc' } });
  assert.equal(plain.refusal, undefined, JSON.stringify(plain.refusal));
});

test('a picked provider is never offered the Diary toolbox, whatever its row says', async (t) => {
  const tool = (name) => ({ type: 'function', function: { name, description: name, parameters: { type: 'object', properties: {} } } });
  const boxes = [{ id: 'diary', label: 'Diary', tools: [tool('diary_search')] }, { id: 'synthetic-public', label: 'Public', tools: [tool('synthetic_lookup')] }];
  const deps = {
    allToolboxes: () => boxes,
    resolveTools: (project) => ({ tools: boxes.filter((b) => (project?.toolboxes || []).includes(b.id)).flatMap((b) => b.tools), dropped: [] }),
  };
  const offered = async (pick) => {
    const r = await send(t, { ...pick, body: { turnToolboxes: ['diary', 'synthetic-public'] }, deps });
    assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
    assert.ok(completions(r).length >= 1, `${JSON.stringify(pick)} ${JSON.stringify(r.replies).slice(0, 1500)}`);
    return completions(r).flatMap((u) => (u.body.tools || []).map((x) => x.function.name));
  };
  assert.ok((await offered({ source: 'local', model: 'synthetic-smart' })).includes('diary_search'), 'control: this box is offered it');
  for (const row of ['alice-api', 'alice-lan', 'team']) {
    const names = await offered({ source: `provider:${row}`, model: 'm' });
    assert.ok(names.includes('synthetic_lookup'), `${row}: ${names}`);
    assert.ok(!names.includes('diary_search'), `${row}: ${names}`);
  }
});

test('a service token never picks a provider; a paired device picks an API provider but never a sign-in', async (t) => {
  const seen = await fakeStore(t);
  const device = { id: 'synthetic-grant', clientName: 'Synthetic' };
  for (const [source, model] of [['provider:alice-api', 'm'], ['cli:claude-cli', 'claude-cli'], ['provider:alice-gpt', 'm']]) {
    const r = await send(t, { source, model, req: relayed('alice', { service: true }) });
    assert.equal(r.refusal?.status, 403, `service ${model}: ${JSON.stringify(r.replies)}`);
    assert.equal(r.upstream.length, 0, `service ${model}`);
  }
  for (const [source, model] of [['cli:claude-cli', 'claude-cli'], ['cli:codex-cli', 'codex-cli'], ['provider:alice-gpt', 'm']]) {
    const r = await send(t, { source, model, device });
    assert.equal(r.refusal?.status, 403, `device ${model}: ${JSON.stringify(r.replies)}`);
    assert.equal(r.upstream.length, 0, `device ${model}`);
  }
  assert.equal(seen.length, 0);
  const api = await send(t, { source: 'provider:alice-api', model: 'm', device });
  assert.equal(api.refusal, undefined, JSON.stringify(api.refusal));
  assert.ok(completions(api).every((u) => u.url.startsWith('https://alice.invalid/')));
});

test('without the front\'s choice header the pick is ignored, as before', async (t) => {
  const r = await send(t, { source: 'provider:alice-api', model: 'm', req: relayed('alice', { choiceHeader: false }) });
  assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
  assert.ok(completions(r).every((u) => u.url.startsWith(DEFAULT_ROW.baseUrl)), JSON.stringify(r.upstream.map((u) => u.url)));
});

test('a source must name its own kind of row: cli: a CLI subscription, provider: any other', async (t) => {
  const seen = await fakeStore(t);
  for (const [source, model] of [['provider:claude-cli', 'claude-cli'], ['cli:alice-api', 'm'], ['cli:alice-gpt', 'm']]) {
    const r = await send(t, { source, model });
    assert.equal(r.refusal?.status, 409, `${source}: ${JSON.stringify(r.replies)}`);
    assert.equal(r.upstream.length, 0, source);
  }
  assert.equal(seen.length, 0);
});

test('the chat\'s effort is the one the turn runs at, on a picked provider and on this box', async (t) => {
  for (const effort of ['low', 'high']) {
    for (const pick of [{ source: 'provider:alice-api', model: 'm' }, { model: 'synthetic-smart' }]) {
      const r = await send(t, { ...pick, body: { effort } });
      assert.equal(r.refusal, undefined, JSON.stringify(r.refusal));
      // Sent as the provider's own field where it has one, else as the hint (reasoning-effort.cjs).
      assert.ok(completions(r).length, `${effort} ${pick.model}: ${JSON.stringify(r.upstream.map((u) => u.url))} ${r.sse.slice(-900)}`);
      const sent = completions(r)[0].body;
      const other = effort === 'low' ? 'high' : 'low';
      const hinted = (level) => sent.messages.some((m) => m.content === HINTS[level]);
      assert.ok(sent.reasoning_effort === effort || hinted(effort), `${effort} ${pick.model}: ${JSON.stringify(sent).slice(0, 600)}`);
      assert.ok(!hinted(other), `${effort} ${pick.model}`);
    }
  }
});

// noevia#4176: the Diary rules read a row by where it sends the request. A custom OpenAI-compatible row that points at a
// cloud API is not flagged external, so a Diary turn on it was not refused.
// (The default row's model is the one this fixture's engine already has loaded; a custom row takes any name.)
const diaryContext = (provider) => (id) => (/^cowork-chat-context-diary[-_]/i.test(id) ? { id, name: 'Chat context', files: [], chats: [], provider, model: provider === 'default' ? 'synthetic-smart' : 'm' } : null);
// Every custom row: a cloud API, a shared one, a LAN address and a loopback address (a proxy or tunnel can sit behind it).
const CLOUD_ROWS = ['alice-api', 'team', 'alice-lan', 'alice-loop'];

test('a Diary scope is refused on a project\'s custom row, whatever its address (cloud, LAN, loopback); the default still answers', async (t) => {
  for (const row of CLOUD_ROWS) {
    for (const body of [{ spaceId: 'free', chatId: 'diary-abc' }, { projectId: 'cowork-chat-context-diary-x' }]) {
      const r = await send(t, { body: { ...body, routing: undefined }, deps: { getProject: (id) => diaryContext(row)(id) } });
      assert.equal(r.refusal?.status, 409, `${row} ${JSON.stringify(body)}: ${JSON.stringify(r.replies).slice(0, 300)}`);
      assert.match(r.refusal.body.error, /Diary chats only use the built-in model or your Inference machines/, `${row} ${JSON.stringify(body)}`);
      assert.equal(completions(r).length, 0, `${row} ${JSON.stringify(body)}: nothing was sent`);
    }
  }
  // The built-in router and an Inference machine's row are the Diary's: they still answer.
  for (const row of ['default', 'machine:box']) {
    const r = await send(t, { body: { projectId: 'cowork-chat-context-diary-x', routing: undefined }, deps: { getProject: (id) => diaryContext(row)(id) } });
    assert.equal(r.refusal, undefined, `${row}: ${JSON.stringify(r.replies).slice(0, 300)}`);
    assert.ok(completions(r).length >= 1, row);
  }
});

test('a chat that has read the Diary is refused on its project\'s custom cloud row, by the mark and by the stored transcript; a clean chat is not', async (t) => {
  const project = { id: 'p1', name: 'P', files: [], chats: [], provider: 'alice-api', model: 'm' };
  const deps = { getProject: (id) => (id === 'p1' ? project : null) };
  const hosts = (r) => completions(r).map((u) => new URL(u.url).host);
  const control = await send(t, { body: { projectId: 'p1', routing: undefined, history: PLAIN_HISTORY }, deps, stored: () => ({ history: PLAIN_HISTORY }) });
  assert.equal(control.refusal, undefined, JSON.stringify(control.replies).slice(0, 300));
  assert.deepEqual(hosts(control), ['alice.invalid'], 'a clean chat still uses its project\'s provider');
  for (const [label, extra] of [['mark', { marked: true }], ['stored transcript', { stored: STORED_DIARY_TRANSCRIPT }]]) {
    const r = await send(t, { body: { projectId: 'p1', routing: undefined, history: PLAIN_HISTORY }, deps, ...extra });
    assert.equal(r.refusal?.status, 409, `${label}: ${JSON.stringify(r.replies).slice(0, 300)}`);
    assert.match(r.refusal.body.error, /Diary chats only use the built-in model or your Inference machines/, label);
    assert.equal(completions(r).length, 0, `${label}: nothing was sent`);
  }
});

// noevia#4176 (the hand-off, switch on): a front naming `providers` is never handed a custom row's turn, whatever its address:
// the front's tool bridge has no per-call Diary rules for a plain row, so the turn stays here, where they run.
test('a front naming providers is not handed a custom row\'s turn: the turn stays in Node and runs the row itself', async (t) => {
  const native = require('./rust-chat-native.cjs');
  const logs = [], log = console.log;
  console.log = (...a) => { logs.push(a.join(' ')); };
  try {
    for (const row of ['alice-api', 'team', 'alice-lan', 'alice-loop']) {
      logs.length = 0;
      const req = relayed('alice');
      req.headers[native.HANDOFF_HEADER] = SECRET; req.headers[native.CAPS_HEADER] = 'providers';
      const r = await send(t, { source: `provider:${row}`, model: 'm', req, deps: { nativeHandoff: native.createHandoff({ secret: SECRET }) }, body: { routing: undefined } });
      assert.equal(r.refusal, undefined, `${row}: ${JSON.stringify(r.replies).slice(0, 300)}`);
      assert.ok(completions(r).length >= 1, `${row}: the turn ran in Node: ${r.sse.slice(0, 300)}`);
      assert.ok(logs.some((l) => /native executor not used for this turn: provider/.test(l)), `${row}: kept here for its row: ${logs.join(' | ').slice(0, 300)}`);
    }
  } finally { console.log = log; }
});

test('Automatic routing keeps a Diary scope on this box even when its project names a custom cloud row', async (t) => {
  // Both roles are the model the fixture's engine already has loaded, so the turn needs no load.
  const roles = { fast: 'synthetic-smart', smart: 'synthetic-smart' };
  const hosts = (r) => completions(r).map((u) => new URL(u.url).host);
  for (const row of CLOUD_ROWS) {
    const r = await send(t, { roles, body: { spaceId: 'free', chatId: 'diary-abc', routing: 'auto' }, deps: { getProject: (id) => diaryContext(row)(id) } });
    assert.equal(r.refusal, undefined, `${row}: ${JSON.stringify(r.replies).slice(0, 300)}`);
    assert.ok(hosts(r).length >= 1 && hosts(r).every((h) => h === 'engine.invalid'), `${row}: stays on the built-in router, went to ${hosts(r)}`);
  }
});
