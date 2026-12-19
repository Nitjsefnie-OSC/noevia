'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { EventEmitter } = require('node:events');

const { createAutoRouter, heuristicWantsReasoning } = require('./auto-router.cjs');
const { clearlySimple } = require('./system-one-router.cjs');
const reasoningEffort = require('./reasoning-effort.cjs');
const thinkingBudget = require('./thinking-budget.cjs');
const hasDavWasm = fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) || process.env.DAV_PARSE_WASM_REQUIRED === '1';
const { createChatHandler } = hasDavWasm ? require('./chat.cjs') : {};
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

const fixture = JSON.parse(
  fs.readFileSync(path.join(__dirname, '../tests/fixtures/auto-think-override-3635.v1.json'), 'utf8'),
);

const router = createAutoRouter({
  roles: () => ({ fast: 'synthetic-fast', smart: 'synthetic-smart' }),
  provider: () => ({ baseUrl: 'http://default.invalid' }),
  headers: () => ({}),
  fetchJson: async () => ({ ok: false, status: 500 }),
  log: { warn: () => {}, log: () => {} },
});

test('#3635 shared table: heuristicWantsReasoning, heuristicWantsSmart, clearlySimple, and fastRouteThinkingOff agree', () => {
  assert.ok(fixture.cases.length >= 25);
  for (const c of fixture.cases) {
    assert.equal(heuristicWantsReasoning(c.message), c.wantsExplicitThinking, `wantsExplicitThinking: ${c.message}`);
    assert.equal(router.heuristicWantsSmart(c.message), c.wantsSmart, `wantsSmart: ${c.message}`);
    assert.equal(clearlySimple(c.message), c.clearlySimple, `clearlySimple: ${c.message}`);
    assert.equal(
      reasoningEffort.fastRouteThinkingOff({ auto: true, routedRole: 'fast', projectEffort: undefined, message: c.message }),
      c.fastThinkingOff,
      `fastRouteThinkingOff: ${c.message}`,
    );
    const wantEffort = c.wantsExplicitThinking ? 'high' : 'low';
    assert.equal(
      reasoningEffort.effortForRoute('high', 'fast', c.message),
      wantEffort,
      `effortForRoute(high, fast): ${c.message}`,
    );
    // Never raises above the admin/account default effort (e.g. low).
    assert.equal(
      reasoningEffort.effortForRoute('low', 'fast', c.message),
      'low',
      `effortForRoute(low, fast) never raises: ${c.message}`,
    );
  }
});

async function runTurn(t, { message, route = 'fast', roles = { fast: 'synthetic-fast', smart: 'synthetic-smart' }, globalEffort = 'default', project = { routing: 'auto' } } = {}) {
  const savedKind = process.env.MODEL_MANAGER_KIND;
  const savedBase = process.env.INFERENCE_BASE_URL;
  process.env.MODEL_MANAGER_KIND = 'llamacpp';
  process.env.INFERENCE_BASE_URL = 'http://default.invalid';
  t.after(() => {
    if (savedKind === undefined) delete process.env.MODEL_MANAGER_KIND; else process.env.MODEL_MANAGER_KIND = savedKind;
    if (savedBase === undefined) delete process.env.INFERENCE_BASE_URL; else process.env.INFERENCE_BASE_URL = savedBase;
  });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-3635-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const requests = [];
  const fetch = async (_url, options) => {
    requests.push(JSON.parse(options.body));
    const sse = 'data: {"choices":[{"delta":{"content":"19"}}]}\n\ndata: [DONE]\n\n';
    return new Response(new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode(sse)); c.close(); } }), {
      status: 200,
      headers: { 'content-type': 'text/event-stream' },
    });
  };
  const events = [];
  const res = Object.assign(new EventEmitter(), {
    writeHead() {},
    write(chunk) {
      for (const line of String(chunk).split('\n')) {
        if (line.startsWith('data: ')) try { events.push(JSON.parse(line.slice(6))); } catch {}
      }
    },
    end() { this.writableEnded = true; this.emit('finish'); },
    writableEnded: false,
    destroyed: false,
  });
  const catalogue = [...new Set(Object.values(roles).filter(Boolean))].map((name) => ({ name, contextTokens: 32768 }));
  const settings = { reasoning_effort_default: globalEffort };
  const { handleChat } = createChatHandler({
    fs, path, crypto, fetch, reasoningEffort,
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: catalogue.map((m) => ({ model_name: m.name, loaded: true, recipe_options: { ctx_size: 32768 } })) } }), ensureLoaded: async () => {}, unload: async () => {}, markUsed() {}, inferenceBusy: () => false },
    authService: { audit() {}, db: { prepare: (sql) => ({ get: () => { const key = /key='([a-z_]+)'/.exec(sql)?.[1]; return key in settings ? { value: settings[key] } : undefined; } }) } },
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-member', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', assets: [], ...project }),
    skillsIndexFor: () => [],
    getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => roles,
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: ['core'], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: [], dropped: [] }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: () => ({ text: 'reduced' }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000,
    json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null,
    classifyFastOrSmart: async () => route,
    servedCatalogue: async () => catalogue,
    modelsInstalled: async () => catalogue,
    missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [{ id: 'core' }],
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    recordUsage() {}, recordToolUse() {},
    executeToolCall: async () => 'unused', awaitApproval: async () => 'approve',
  });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat', message });
  const meta = events.find((e) => e.type === 'meta' && e.reasoningEffort);
  return { request: requests[0], effort: meta?.reasoningEffort, thinkingCap: meta?.thinkingCap, route: events.find((e) => e.type === 'meta' && e.route)?.route };
}

test('#3635: explicit think prompt in Auto overrides Fast -> routes to Smart with thinking ON and thinkingCap applied', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const { request, effort, thinkingCap, route } = await runTurn(t, {
    message: '12+7, think it through',
    route: 'fast',
    globalEffort: 'default',
  });
  assert.equal(route, 'smart');
  assert.equal(request.model, 'synthetic-smart');
  assert.equal(effort, 'default');
  assert.notEqual(request.chat_template_kwargs?.enable_thinking, false, 'thinking must stay enabled');
  assert.equal(thinkingCap, thinkingBudget.thinkingCap('default', 8192), 'thinking cap still applies');
});

test('#3635: admin reasoning_effort_default=low cap still applies to explicit think prompt', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const { request, effort, thinkingCap } = await runTurn(t, {
    message: '12+7, think it through',
    route: 'fast',
    globalEffort: 'low',
  });
  assert.equal(request.model, 'synthetic-smart');
  assert.equal(effort, 'low', 'never raises above admin default');
  assert.notEqual(request.chat_template_kwargs?.enable_thinking, false);
  assert.equal(thinkingCap, thinkingBudget.thinkingCap('low', 8192), 'low thinking cap still applies');
});

test('#3635: Fast-only workspace (no Smart role) still keeps thinking ON for explicit think prompt', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  const { request, effort, thinkingCap } = await runTurn(t, {
    message: '12+7, think it through',
    route: 'fast',
    roles: { fast: 'qwen3.5-9b-synthetic-fast' },
    globalEffort: 'default',
  });
  assert.equal(request.model, 'qwen3.5-9b-synthetic-fast');
  assert.equal(effort, 'default');
  assert.notEqual(request.chat_template_kwargs?.enable_thinking, false, 'nativeThinking must not turn thinking off');
  assert.equal(thinkingCap, thinkingBudget.thinkingCap('default', 8192));
});

test('#3635: plain short prompt and casual think phrasing keep unchanged Fast thinking-off behaviour', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  for (const message of ['12+7', 'Say hello', 'What do you think?']) {
    const { request, effort, thinkingCap, route } = await runTurn(t, {
      message,
      route: 'fast',
      globalEffort: 'high',
    });
    assert.equal(route, 'fast', message);
    assert.equal(request.model, 'synthetic-fast', message);
    assert.equal(effort, 'low', message);
    assert.deepEqual(request.chat_template_kwargs, { enable_thinking: false }, message);
    assert.equal(thinkingCap, undefined, message);
  }
});

test('#3635 follow-up: negations (straight and curly apostrophes) and brainstorming let\'s think of stay Fast thinking-off', { skip: !hasDavWasm && 'dav-parse.wasm not built' }, async (t) => {
  for (const message of [
    "don't think it through",
    'don\u2019t think it through',
    'no need to think hard',
    '12+7 without thinking',
    "let's think of a name",
    'let\u2019s think of a name',
  ]) {
    const { request, effort, thinkingCap, route } = await runTurn(t, {
      message,
      route: 'fast',
      globalEffort: 'high',
    });
    assert.equal(route, 'fast', message);
    assert.equal(request.model, 'synthetic-fast', message);
    assert.equal(effort, 'low', message);
    assert.deepEqual(request.chat_template_kwargs, { enable_thinking: false }, message);
    assert.equal(thinkingCap, undefined, message);
  }

  const curlyPos = await runTurn(t, {
    message: 'Let\u2019s think about this: 12+7',
    route: 'fast',
    globalEffort: 'default',
  });
  assert.equal(curlyPos.route, 'smart');
  assert.notEqual(curlyPos.request.chat_template_kwargs?.enable_thinking, false);
});
