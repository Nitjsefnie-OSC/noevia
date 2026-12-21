'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// End-to-end chat.cjs verification for NOEVIA_STABLE_SYSTEM_PREFIX and NOEVIA_STABLE_TOOL_SCHEMA.
// Synthetic fixtures only; scripted fake model; no network; no real data.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const { createToolGate } = require('./tool-gate.cjs');
const runtimeIdentity = require('./runtime-identity.cjs');

const fn = (name, properties = {}, required = []) => ({
  type: 'function',
  function: {
    description: `${name} (synthetic)`,
    parameters: { required, properties, type: 'object' },
    name,
  },
});
const sse = (...frames) => ({
  ok: true,
  status: 200,
  body: (async function* () {
    for (const f of frames) yield Buffer.from(`data: ${JSON.stringify(f)}\n\n`);
  })(),
});
const text = (t) => sse({ choices: [{ delta: { content: t } }] });
const call = (name, args) => sse({ choices: [{ delta: { tool_calls: [{ index: 0, id: 'c1', function: { name, arguments: JSON.stringify(args) } }] } }] });

function setEnv(t, name, value) {
  const prev = process.env[name];
  if (value === undefined) delete process.env[name];
  else process.env[name] = value;
  t.after(() => {
    if (prev === undefined) delete process.env[name];
    else process.env[name] = prev;
  });
}

async function runChat(t, { message, history = [], replies, tools = [], filesBlock = 'Synthetic excerpt alpha.', files = [], gate = null, isWriteTool = () => false, execute = async () => 'SYNTHETIC RESULT', codeTasks = [], skills = [] }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-prefix-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const requests = [];
  const events = [];
  let i = 0;
  const fetch = async (url, init) => {
    if (String(url).endsWith('/chat/completions')) {
      requests.push(JSON.parse(init.body));
      return replies[i++] || text('fallback');
    }
    throw new Error(`unexpected fetch: ${url}`);
  };
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (line) => events.push(JSON.parse(line.slice(6)));
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const project = {
    id: 'synth-project',
    name: 'Synthetic Project',
    goal: 'Summarize synthetic specs.',
    instructions: 'Be concise.',
    model: 'synth-model',
    toolsMode: 'manual',
    toolboxes: tools.length ? ['synth'] : [],
    sharedContext: { chat: codeTasks.length > 0, code: false },
    assets: [],
    files,
  };
  const { handleChat } = createChatHandler({
    modelManager: {
      enabled: true,
      health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'synth-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }),
    },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { audit() {} },
    crypto: require('node:crypto'),
    path,
    fs,
    fetch,
    HISTORY_CAP: 20,
    DEFAULT_PROVIDER_ID: 'default',
    createToolExchange,
    currentWorkspace: () => ({ userId: 'synth-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => project,
    skillsIndexFor: () => skills,
    codeTasksFor: () => codeTasks,
    getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => null,
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: [],
    CONNECTOR_BOXES: new Set(['gdrive']),
    connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: 'synth-user' } }, workspace: { userId: 'synth-user' } }) },
    resolveTools: () => ({ tools, dropped: [] }),
    isWriteTool,
    rag: {
      filesContext: async (pid, readable, q, uid, onSources) => {
        onSources?.([{ file: 'big.txt', body: 'excerpt' }], [{ file: 'big.txt', body: 'excerpt' }]);
        return filesBlock;
      },
    },
    prefill: { recordSample() {} },
    reduceToolResult: (text) => ({ text: String(text) }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid',
    TOOL_RESULT_CAP: 8000,
    json: () => {},
    saveChats() {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    lastLoadedModel: () => null,
    classifyFastOrSmart: async () => 'fast',
    servedCatalogue: async () => [],
    modelsInstalled: async () => [],
    missingRoles: () => [],
    staleRolesError: () => null,
    allToolboxes: () => (tools.length ? [{ id: 'synth', label: 'Synthetic', tools }] : []),
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    recordUsage() {},
    recordToolUse() {},
    executeToolCall: async (_proj, name, args) => execute(name, args),
    awaitApproval: async () => 'approve',
    ...(gate ? { toolGate: gate } : {}),
  });
  await handleChat({}, res, { projectId: 'synth-project', chatId: 'synth-chat', message, history }, { user: { id: 'synth-user' } });
  return { requests, events };
}

test('NOEVIA_STABLE_SYSTEM_PREFIX=1 moves dynamic sysParts out of system prompt across turns', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_SYSTEM_PREFIX', '1');
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('z_tool', { a: { type: 'string' } }), fn('a_tool', { b: { type: 'string' } })];
  const files = [{ name: 'big.txt', content: 'x'.repeat(5000) }];
  const r1 = await runChat(t, {
    message: 'Turn 1 question',
    tools,
    files,
    filesBlock: 'Excerpt ONE',
    codeTasks: [{ id: 'c1', task: 'Task ONE', status: 'done', updatedAt: 100 }],
    replies: [text('Answer 1')],
  });
  const r2 = await runChat(t, {
    message: 'Turn 2 question',
    history: [{ role: 'user', content: 'Turn 1 question' }, { role: 'assistant', content: 'Answer 1' }],
    tools: [...tools].reverse(),
    files,
    filesBlock: 'Excerpt TWO',
    codeTasks: [{ id: 'c2', task: 'Task TWO', status: 'done', updatedAt: 200 }],
    replies: [text('Answer 2')],
  });
  assert.equal(r1.requests[0].messages[0].content, r2.requests[0].messages[0].content, 'system message must stay byte-identical');
  assert.ok(!r1.requests[0].messages[0].content.includes('Excerpt ONE'));
  assert.ok(!r1.requests[0].messages[0].content.includes('Task ONE'));
  assert.ok(r1.requests[0].messages.at(-1).content.includes('Excerpt ONE'));
  assert.ok(r2.requests[0].messages.at(-1).content.includes('Excerpt TWO'));
  assert.equal(JSON.stringify(r1.requests[0].tools), JSON.stringify(r2.requests[0].tools));
  assert.deepEqual(r1.requests[0].tools.map((x) => x.function.name), ['a_tool', 'z_tool']);
});

test('NOEVIA_STABLE_TOOL_SCHEMA=1 keeps tools and uses tool_choice: "none" on finalPass after prefetch', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('get_current_time')];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  const { requests } = await runChat(t, {
    message: 'Latest synthetic status?',
    tools,
    gate,
    replies: [text('Final answer from prefetch.')],
  });
  assert.equal(requests.length, 1);
  assert.deepEqual(requests[0].tools.map((x) => x.function.name), ['get_current_time', 'web_search']);
  assert.equal(requests[0].tool_choice, 'none');
  assert.ok(!requests[0].messages[0].content.includes(runtimeIdentity.NO_TOOLS_LINE));
  assert.ok(requests[0].messages[0].content.includes('Tools bound for this turn: get_current_time, web_search.'));
});

test('NOEVIA_STABLE_TOOL_SCHEMA=1 keeps search tool schema after prefetch with writes offered and refuses calls to it', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('save_note', { title: { type: 'string' } })];
  const executed = [];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  const { requests, events } = await runChat(t, {
    message: 'Search and save note.',
    tools,
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async (name) => { executed.push(name); return 'OK'; },
    replies: [call('web_search', { query: 'again' }), text('Done.')],
  });
  assert.ok(requests.length >= 1);
  assert.deepEqual(requests[0].tools.map((x) => x.function.name), ['save_note', 'web_search']);
  assert.equal(executed.length, 1, 'only the initial prefetch should run; the suppressed repeat call must not execute');
  assert.ok(events.some((e) => e.type === 'tool_result' && e.notRun === true && /already ran/.test(e.text)));
});
