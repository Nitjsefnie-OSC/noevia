'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// handleChat's per-turn toolbox selection (#237): which boxes reach the tool router and which
// tools reach the model. Synthetic fixtures only; the model is a fake that answers once.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

const BOXES = [
  { id: 'core', tools: [{ type: 'function', function: { name: 'core_time' } }] },
  { id: 'web-search', tools: [{ type: 'function', function: { name: 'web_search' } }, { type: 'function', function: { name: 'web_blocked' } }] },
  { id: 'diary', tools: [{ type: 'function', function: { name: 'diary_search' } }] },
  { id: 'gdrive', tools: [{ type: 'function', function: { name: 'gdrive_list' } }] },
  { id: 'oauth-box', tools: [{ type: 'function', function: { name: 'oauth_list' } }] },
];

async function run(t, { turnToolboxes, projectToolboxes = ['core'], diary = false, narrow = false, webMode, boxes = BOXES, user = { id: 'synthetic-user', role: 'member' } }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-turn-boxes-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = new EventEmitter(); res.writeHead = () => {}; const written = []; res.write = (c) => { written.push(String(c)); }; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  let routed = null, offered = null;
  const fetch = async (_url, init) => {
    offered = (JSON.parse(init.body).tools || []).map((x) => x.function.name);
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'ok' } }] }) + '\n\n'); })() };
  };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => diary },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: user && user.id, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [], toolboxes: projectToolboxes }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(['oauth-box']), accountReady: () => false, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => { routed = [...ids]; return { ids, routed: false, narrowed: narrow }; } }, DEFAULT_TOOLBOXES: ['core'],
    CONNECTOR_BOXES: new Set(['gdrive']), connectedBoxes: () => [],
    toolPolicy: { mode: (_u, name) => (name === 'web_blocked' ? 'block' : 'allow') }, requestScope: { getStore: () => ({ authn: user ? { user } : null }) },
    // The real resolver's contract: the selected boxes' tools minus the blocked ones.
    resolveTools: (project, _model, blocked) => ({ tools: BOXES.filter((b) => project.toolboxes.includes(b.id)).flatMap((b) => b.tools).filter((x) => !blocked(x.function.name)), dropped: [] }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => boxes, executeToolCall: async () => 'unused', grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {},
  });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'fixture-chat', message: 'synthetic question', ...(turnToolboxes ? { turnToolboxes } : {}), ...(webMode ? { webMode } : {}) });
  const events = written.join('').split('\n').filter((l) => l.startsWith('data: ')).map((l) => { try { return JSON.parse(l.slice(6)); } catch { return null; } }).filter(Boolean);
  return { routed, offered, events };
}

test('a turn toolbox the server offers is added for that turn', async (t) => {
  const f = await run(t, { turnToolboxes: ['web-search'] });
  assert.deepEqual(f.routed, ['core', 'web-search']);
  assert.ok(f.offered.includes('web_search'));
});

test('unoffered, connector and signed-out turn toolboxes are dropped; blocked tools never reach the model', async (t) => {
  const f = await run(t, { turnToolboxes: ['no-such-box', 'gdrive', 'oauth-box', 'web-search', 42] });
  assert.deepEqual(f.routed, ['core', 'web-search']);
  for (const name of ['gdrive_list', 'oauth_list', 'web_blocked']) assert.equal(f.offered.includes(name), false, name);
});

test('Diary tools are not offered when the Diary add-on is off, from the turn or the project', async (t) => {
  const off = await run(t, { turnToolboxes: ['diary'], projectToolboxes: ['core', 'diary'] });
  assert.equal(off.routed.includes('diary'), false);
  assert.equal(off.offered.includes('diary_search'), false);
  const on = await run(t, { turnToolboxes: ['diary'], diary: true });
  assert.ok(on.offered.includes('diary_search'));
});

test('the "Using:" scope carries the box ids beside the joined English text, so the client can translate it (#624)', async (t) => {
  const boxes = [
    { id: 'core', label: 'Core', source: 'builtin', tools: BOXES[0].tools },
    { id: 'diary', label: 'Diary', source: 'mcp', inApp: true, tools: BOXES[2].tools },
    { id: 'web-search', label: 'Web search', source: 'mcp', tools: BOXES[1].tools },
  ];
  const f = await run(t, { narrow: true, diary: true, webMode: 'on', boxes, projectToolboxes: ['core', 'diary', 'web-search'] });
  const scope = f.events.find((e) => e.type === 'tools_scope');
  assert.equal(scope.text, 'Core, Diary, Web search', 'the joined string is unchanged for older clients');
  assert.deepEqual(scope.boxes, [
    { id: 'core', label: 'Core', inApp: true },
    { id: 'diary', label: 'Diary', inApp: true },
    { id: 'web-search', label: 'Web search', inApp: false },
  ]);
  const wide = await run(t, { narrow: false, boxes });
  const all = wide.events.find((e) => e.type === 'tools_scope');
  assert.equal(all.text, '');
  assert.equal('boxes' in all, false, 'nothing is narrowed, so there are no ids to send');
});

test('the "Using:" scope marks every in-app box the server ships, MCP-backed or built in, and no third party box (#615)', async (t) => {
  const { buildInAppBoxes } = require('../tests/server/toolbox-inapp-fixture.cjs');
  const shipped = buildInAppBoxes().allToolboxes().filter((b) => b.id !== 'gdrive');
  const foreign = { id: 'their-box', label: 'Theirs', source: 'mcp', tools: [{ type: 'function', function: { name: 'their_tool' } }] };
  const boxes = [...shipped, foreign];
  const f = await run(t, { narrow: true, diary: true, webMode: 'on', boxes, projectToolboxes: boxes.map((b) => b.id) });
  const scope = f.events.find((e) => e.type === 'tools_scope');
  const byId = Object.fromEntries(scope.boxes.map((b) => [b.id, b]));
  for (const box of shipped) assert.equal(byId[box.id].inApp, true, `tools_scope ${box.id} (source ${box.source})`);
  assert.equal(byId['their-box'].inApp, false);
});

test('a chip that adds a box names it in the "Using:" scope; a chip for a box the project has names nothing (noevia-web#284)', async (t) => {
  const boxes = [
    { id: 'core', label: 'Core', source: 'builtin', tools: BOXES[0].tools },
    { id: 'web-search', label: 'Web search', source: 'mcp', tools: BOXES[1].tools },
  ];
  const added = await run(t, { turnToolboxes: ['web-search'], boxes });
  const scope = added.events.find((e) => e.type === 'tools_scope');
  assert.equal(scope.text, 'Core, Web search');
  assert.deepEqual(scope.boxes.map((b) => b.id), ['core', 'web-search']);
  const already = await run(t, { turnToolboxes: ['web-search'], projectToolboxes: ['core', 'web-search'], boxes });
  const none = already.events.find((e) => e.type === 'tools_scope');
  assert.equal(none.text, '');
  assert.equal('boxes' in none, false);
});
