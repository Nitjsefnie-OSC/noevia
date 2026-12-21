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
const call = (name, args, id = 'c1', index = 0) => sse({ choices: [{ delta: { tool_calls: [{ index, id, function: { name, arguments: JSON.stringify(args) } }] } }] });
const calls = (...items) => sse({ choices: [{ delta: { tool_calls: items.map(([name, args, id], index) => ({ index, id: id || `c${index + 1}`, function: { name, arguments: JSON.stringify(args) } })) } }] });

function setEnv(t, name, value) {
  const prev = process.env[name];
  if (value === undefined) delete process.env[name];
  else process.env[name] = value;
  t.after(() => {
    if (prev === undefined) delete process.env[name];
    else process.env[name] = prev;
  });
}

async function runChat(t, { message, history = [], replies, tools = [], filesBlock = 'Synthetic excerpt alpha.', files = [], gate = null, isWriteTool = () => false, execute = async () => 'SYNTHETIC RESULT', codeTasks = [], skills = [], resolveTools = null, chatToolRouter = null, allToolboxes = null, toolboxes = null }) {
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
    toolboxes: toolboxes || (tools.length ? ['synth'] : []),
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
    chatToolRouter: chatToolRouter || { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: [],
    CONNECTOR_BOXES: new Set(['gdrive']),
    connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: 'synth-user' } }, workspace: { userId: 'synth-user' } }) },
    resolveTools: resolveTools || (() => ({ tools, dropped: [] })),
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
    allToolboxes: allToolboxes || (() => (tools.length ? [{ id: 'synth', label: 'Synthetic', tools }] : [])),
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

test('H2: solo suppressed search call after prefetch continues to round 1 and returns final answer', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('save_note', { title: { type: 'string' } })];
  const executed = [];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  const { requests, events } = await runChat(t, {
    message: 'Search and maybe save.',
    tools,
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async (name) => { executed.push(name); return 'PREFETCH RESULT'; },
    replies: [call('web_search', { query: 'again' }, 'dup-search', 0), text('SHOULD_REACH_ROUND_1')],
  });
  assert.equal(requests.length, 2, 'solo suppressed call must continue to round 1 instead of ending empty');
  const deltas = events.filter((e) => e.type === 'delta').map((e) => e.text).join('');
  assert.equal(deltas, 'SHOULD_REACH_ROUND_1');
  assert.deepEqual(executed, ['web_search']);
  const toolResults = events.filter((e) => e.type === 'tool_result');
  assert.deepEqual(toolResults.map((e) => ({ idx: e.index, name: e.name, notRun: !!e.notRun })), [
    { idx: 0, name: 'web_search', notRun: false },
    { idx: 1, name: 'web_search', notRun: true },
  ]);
  const r1Msgs = requests[1].messages;
  const assistantCalls = r1Msgs.filter((m) => m.role === 'assistant' && Array.isArray(m.tool_calls));
  assert.equal(assistantCalls.length, 2, 'round 1 must include both prefetch and suppressed tool_calls');
  const toolReplies = r1Msgs.filter((m) => m.role === 'tool');
  assert.equal(toolReplies.length, 2);
  assert.match(toolReplies[1].content, /already ran/);
});

test('H2: solo suppressed search call on last tool round triggers finalPass with tool_choice: "none"', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('save_note', { title: { type: 'string' } })];
  const executed = [];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  const { requests, events } = await runChat(t, {
    message: 'Search and maybe save.',
    tools,
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async (name) => { executed.push(name); return 'PREFETCH RESULT'; },
    replies: [
      call('web_search', { query: 'again-1' }, 's1', 0),
      call('web_search', { query: 'again-2' }, 's2', 0),
      text('FINAL_AFTER_SUPPRESSED'),
    ],
  });
  assert.equal(requests.length, 3, 'two suppressed rounds should trigger one bounded finalPass');
  assert.equal(requests[2].tool_choice, 'none');
  const deltas = events.filter((e) => e.type === 'delta').map((e) => e.text).join('');
  assert.equal(deltas, 'FINAL_AFTER_SUPPRESSED');
  assert.deepEqual(executed, ['web_search']);
});

test('M3: toolOffset stays unique and monotonic on mixed allowed + suppressed calls and solo suppressed calls', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('save_note', { title: { type: 'string' } })];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  // Mixed round: [save_note(0), web_search(1)] then round 1 [save_note(0)].
  const mixed = await runChat(t, {
    message: 'Search and save twice.',
    tools,
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async () => 'OK',
    replies: [
      calls(['save_note', { title: 'first' }, 'c-save-1'], ['web_search', { query: 'again' }, 'c-save-1']),
      call('save_note', { title: 'second' }, 'c-save-2', 0),
      text('Mixed done.'),
    ],
  });
  const mixedResults = mixed.events.filter((e) => e.type === 'tool_result').map((e) => ({ idx: e.index, name: e.name, notRun: !!e.notRun }));
  const mixedIndices = mixedResults.map((r) => r.idx);
  assert.equal(new Set(mixedIndices).size, mixedIndices.length, `indices must not collide: ${JSON.stringify(mixedResults)}`);
  assert.deepEqual(mixedResults, [
    { idx: 0, name: 'web_search', notRun: false },
    { idx: 2, name: 'web_search', notRun: true },
    { idx: 1, name: 'save_note', notRun: false },
    { idx: 3, name: 'save_note', notRun: false },
  ]);
  // Verify duplicate IDs in mixed round were deduplicated in round 1 assistant tool_calls.
  const r1Assistant = mixed.requests[1].messages.filter((m) => m.role === 'assistant' && Array.isArray(m.tool_calls)).at(-1);
  assert.equal(r1Assistant.tool_calls.length, 2);
  assert.equal(new Set(r1Assistant.tool_calls.map((c) => c.id)).size, 2);

  // Solo suppressed round 0 followed by round 1 [save_note(0)] (kills M4).
  const solo = await runChat(t, {
    message: 'Search then save.',
    tools,
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async () => 'OK',
    replies: [
      call('web_search', { query: 'again' }, 's1', 0),
      call('save_note', { title: 'after-suppressed' }, 's2', 0),
      text('Solo done.'),
    ],
  });
  const soloResults = solo.events.filter((e) => e.type === 'tool_result').map((e) => ({ idx: e.index, name: e.name, notRun: !!e.notRun }));
  const soloIndices = soloResults.map((r) => r.idx);
  assert.equal(new Set(soloIndices).size, soloIndices.length, `solo indices must not collide: ${JSON.stringify(soloResults)}`);
  assert.deepEqual(soloResults, [
    { idx: 0, name: 'web_search', notRun: false },
    { idx: 1, name: 'web_search', notRun: true },
    { idx: 2, name: 'save_note', notRun: false },
  ]);
});

test('L6: more_tools widening inherits suppressedSearchTools after prefetch', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const box1Tools = [fn('web_search', { query: { type: 'string' } }, ['query']), fn('save_note', { title: { type: 'string' } })];
  const box2Tools = [fn('web_extract', { url: { type: 'string' } }, ['url'])];
  const allTools = [...box1Tools, ...box2Tools];
  const executed = [];
  const gate = {
    record() {},
    evaluate: async () => ({ decision: { tool: 'web_search', mode: 'prefetch', args: { query: 'synthetic' } }, source: 'decision', confidence: 0.99, elapsedMs: 1 }),
  };
  const { events } = await runChat(t, {
    message: 'Search and widen.',
    tools: allTools,
    toolboxes: ['box1', 'box2'],
    gate,
    isWriteTool: (n) => n === 'save_note',
    execute: async (name) => { executed.push(name); return 'OK'; },
    chatToolRouter: { select: async () => ({ ids: ['box1'], routed: true, narrowed: true }) },
    allToolboxes: () => [
      { id: 'box1', label: 'Box 1', tools: box1Tools },
      { id: 'box2', label: 'Box 2', tools: box2Tools },
    ],
    resolveTools: (sel) => ({ tools: sel.toolboxes.includes('box2') ? allTools : box1Tools, dropped: [] }),
    replies: [
      call('more_tools', {}, 'mt1', 0),
      call('web_extract', { url: 'https://example.invalid' }, 'ext1', 0),
      text('Done after widen.'),
    ],
  });
  assert.deepEqual(executed, ['web_search'], 'widened web_extract must be suppressed after prefetch');
  assert.ok(events.some((e) => e.type === 'tool_result' && e.name === 'web_extract' && e.notRun === true && /already ran/.test(e.text)));
  assert.equal(events.filter((e) => e.type === 'delta').map((e) => e.text).join(''), 'Done after widen.');
});

test('M8: runtimeIdentity receives canonically sorted tools before context.prepare', async (t) => {
  setEnv(t, 'NOEVIA_STABLE_TOOL_SCHEMA', '1');
  const chatContext = require('./chat-context.cjs');
  const origPrepare = chatContext.prepare;
  const capturedSys = [];
  chatContext.prepare = async (opts) => {
    const sysMsg = opts.messages.find((m) => m.role === 'system');
    capturedSys.push(sysMsg ? sysMsg.content : '');
    return origPrepare(opts);
  };
  t.after(() => { chatContext.prepare = origPrepare; });

  const tools = [fn('z_tool', { a: { type: 'string' } }), fn('a_tool', { b: { type: 'string' } })];
  await runChat(t, { message: 'Permute check 1', tools, replies: [text('ok 1')] });
  await runChat(t, { message: 'Permute check 2', tools: [...tools].reverse(), replies: [text('ok 2')] });

  assert.equal(capturedSys.length, 2);
  assert.equal(capturedSys[0], capturedSys[1], 'wire system message before round 0 must be byte-identical for permuted tools');
  assert.ok(capturedSys[0].includes('Tools bound for this turn: a_tool, z_tool.'));
});
