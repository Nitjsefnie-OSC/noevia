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
async function send(t, { user = 'alice', source, model, body = {}, device, req, chatgpt = 'connected', roles = null, deps = {} } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-provider-pick-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const replies = [], upstream = [];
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
    currentWorkspace: () => ({ userId: user, dir, assetDir: () => '/synthetic-only' }),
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
    assert.deepEqual(seen[0].body, { userId: 'alice', prompt: 'What I typed', ...cli });
    assert.equal(seen[0].cookie, 'cowork_session=synthetic');
    assert.ok(r.sse.includes('from the subscription'), r.sse.slice(0, 400));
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
function assertDiaryRefused(r, label) {
  assert.equal(r.refusal?.status, 409, `${label}: ${JSON.stringify(r.replies)}`);
  assert.equal(r.refusal.body.error, choice.PICK_DIARY_TEXT, label);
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

test('a chat whose history holds Diary tool results refuses a pick', async (t) => {
  const seen = await fakeStore(t);
  const history = [{ role: 'user', content: 'what did I write?' }, { role: 'tool', name: 'diary_search', content: 'DIARY-SUMMARY' }, { role: 'assistant', content: 'You wrote about it.' }];
  for (const [source, model] of PICKS) assertDiaryRefused(await send(t, { source, model, body: { history } }), source);
  assert.equal(seen.length, 0);
  // The same chat still answers on this box.
  assert.equal((await send(t, { source: 'local', model: 'synthetic-loaded', body: { history } })).refusal, undefined);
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
