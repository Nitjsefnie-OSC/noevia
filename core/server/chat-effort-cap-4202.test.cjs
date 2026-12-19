'use strict';
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// #4202 LOW-1: route/handler-level enforcement test for Node chat.cjs.
// Calls createChatHandler end-to-end and verifies that deleting the capEffort call site
// in core/server/chat.cjs fails this test.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');

const { createChatHandler } = require('./chat.cjs');
const { createProviderRegistry } = require('./providers.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const turn = require('./rust-chat-turn.cjs');

const SECRET = 'synthetic-front-secret-0123456789abcdef';
process.env.NOEVIA_INTERNAL_SECRET = SECRET;

function relayed(user) {
  const headers = {
    'x-noevia-store-token': SECRET,
    [turn.USER_HEADER]: user,
    [turn.CHOICE_HEADER]: '1',
    cookie: 'cowork_session=synthetic',
  };
  const req = { method: 'POST', url: turn.TURN_PATH, socket: { remoteAddress: '127.0.0.1' }, headers };
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: () => {} }).accept(req, {}), 'turn');
  return req;
}

async function runTurn(t, { role, maxEffort, effort }) {
  const user = role === 'admin' ? 'qa-admin' : 'qa-member';
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-effort-cap-4202-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const upstream = [];
  const fetch = async (url, init) => {
    upstream.push({ url: String(url), body: init?.body ? JSON.parse(init.body) : null });
    const sse = 'data: {"choices":[{"index":0,"delta":{"content":"ok"}}]}\n\ndata: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n';
    return new Response(sse, { status: 200, headers: { 'content-type': 'text/event-stream' } });
  };
  const replies = [];
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (c) => { replies.push({ sse: String(c) }); };
  res.end = () => { res.writableEnded = true; res.emit('finish'); };

  const providerRow = {
    id: 'default',
    label: 'QA API',
    baseUrl: 'http://127.0.0.1:11434/v1',
    apiKey: '',
    enabled: true,
    capabilities: { reasoningEffortParam: true },
  };
  const registry = createProviderRegistry({ PROVIDERS: [providerRow], DEFAULT_PROVIDER_ID: 'default' });

  const settings = {
    reasoning_effort_default: 'default',
    reasoning_effort_max: maxEffort,
    auto_sampling_presets_enabled: 'false',
  };
  const fakeDb = {
    prepare(sql) {
      return {
        get() {
          for (const [k, v] of Object.entries(settings)) {
            if (sql.includes(`'${k}'`)) return v === undefined ? undefined : { value: v };
          }
          return undefined;
        },
      };
    },
  };

  const { handleChat } = createChatHandler({
    modelManager: { enabled: false },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { db: fakeDb, audit() {}, diaryEnabled: () => false },
    crypto: require('node:crypto'),
    path,
    fs,
    fetch,
    HISTORY_CAP: 20,
    DEFAULT_PROVIDER_ID: 'default',
    createToolExchange,
    currentWorkspace: () => ({ userId: user, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => null,
    skillsIndexFor: () => [],
    getProvider: registry.getProvider,
    providerHeaders: registry.providerHeaders,
    autoRoles: () => null,
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => false,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: [],
    CONNECTOR_BOXES: new Set(),
    connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: user, role } }, workspace: { userId: user } }) },
    resolveTools: () => ({ tools: [], dropped: [] }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: (r) => ({ text: String(r) }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid',
    TOOL_RESULT_CAP: 8000,
    saveChats() {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-model',
    classifyFastOrSmart: async () => 'smart',
    servedCatalogue: async () => [{ name: 'synthetic-model', loaded: true }],
    modelsInstalled: async () => [{ name: 'synthetic-model', loaded: true }],
    missingRoles: () => [],
    staleRolesError: () => null,
    allToolboxes: () => [],
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    awaitApproval: async () => 'deny',
    recordUsage() {},
    recordToolUse() {},
    executeToolCall: async () => '',
    chatgptEnabled: () => false,
    chatgptOAuth: { status: () => ({ state: 'disconnected' }), fetchFor: () => fetch },
    json: (_res, status, payload) => { replies.push({ status, body: payload }); },
  });

  await handleChat(
    relayed(user),
    res,
    {
      chatId: 'qa-effort-chat',
      message: 'Explain this.',
      history: [],
      source: 'local',
      model: 'synthetic-model',
      routing: 'manual',
      effort,
    },
    { user: { id: user, role } },
  );

  const comp = upstream.find((u) => /\/chat\/completions$/.test(u.url));
  assert.ok(comp, `expected upstream completion call, got replies=${JSON.stringify(replies)}`);
  return comp.body;
}

test('#4202 Node chat handler caps member effort to reasoning_effort_max and leaves admin uncapped', async (t) => {
  // Member asks for high under low cap -> upstream must receive low
  const memLow = await runTurn(t, { role: 'member', maxEffort: 'low', effort: 'high' });
  assert.equal(memLow.reasoning_effort, 'low', 'member effort=high must be clamped to low');

  // Member asks for high under default cap -> upstream omits reasoning_effort (default)
  const memDefault = await runTurn(t, { role: 'member', maxEffort: 'default', effort: 'high' });
  assert.equal(memDefault.reasoning_effort, undefined, 'member effort=high under default cap must clamp to default');

  // Admin asks for high under low cap -> uncapped
  const admHigh = await runTurn(t, { role: 'admin', maxEffort: 'low', effort: 'high' });
  assert.equal(admHigh.reasoning_effort, 'high', 'admin must remain uncapped');
});
