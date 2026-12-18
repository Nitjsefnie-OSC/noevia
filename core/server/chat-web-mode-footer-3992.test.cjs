'use strict';
// #3992: Node-deferred chat path tests for webMode (on/auto/off), account web permissions,
// tool-routing pinning, and turn footer (tools_scope) derived from the real per-turn enabled tool set.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

const fn = (name) => ({ type: 'function', function: { name, description: name, parameters: { type: 'object', properties: {} } } });
const BOXES = [
  { id: 'core', label: 'Core', source: 'builtin', tools: [fn('get_current_time')] },
  { id: 'web-search', label: 'Web search', source: 'mcp', tools: [fn('tavily_search'), fn('tavily_extract'), fn('tavily_research')], reads: ['tavily_search', 'tavily_extract', 'tavily_research'] },
  { id: 'gdrive', label: 'Google Drive', source: 'mcp', tools: [fn('drive_search_files'), fn('drive_read_file')], reads: ['drive_search_files', 'drive_read_file'] },
  { id: 'offline-wikipedia', label: 'Wikipedia', source: 'mcp', tools: [fn('wikipedia_search')], reads: ['wikipedia_search'] },
];

async function run(t, {
  message = 'Summarise this short note for me.',
  webMode,
  webChip,
  prefs,
  connected = [],
  blockedTools = [],
  narrowTo = null,
  toolsMode = 'auto',
  projectToolboxes = ['core'],
  modelToolCalls = [],
  boxes = BOXES,
} = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-3992-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  if (prefs) fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: prefs }));
  const res = new EventEmitter();
  res.writeHead = () => {};
  const written = [];
  res.write = (c) => { written.push(String(c)); };
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  const blockedSet = new Set(blockedTools);
  let offered = null;
  let round = 0;
  const executed = [];
  const fetch = async (_url, init) => {
    const req = JSON.parse(init.body);
    if (round === 0) offered = (req.tools || []).map((x) => x.function.name);
    round += 1;
    if (round === 1 && modelToolCalls.length > 0) {
      const toolCalls = modelToolCalls.map((c, idx) => ({
        index: idx,
        id: `call_qa_${idx}`,
        type: 'function',
        function: { name: c.name, arguments: JSON.stringify(c.args || {}) },
      }));
      return {
        ok: true,
        body: (async function* () {
          yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { role: 'assistant', tool_calls: toolCalls }, finish_reason: null }] }) + '\n\n');
          yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: {}, finish_reason: 'tool_calls' }] }) + '\n\n');
          yield Buffer.from('data: [DONE]\n\n');
        })(),
      };
    }
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'ok' } }] }) + '\n\n'); })() };
  };
  const user = { id: 'qa-3992-member', role: 'member' };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { audit() {}, diaryEnabled: () => false },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: user.id, dir, assetDir: () => '/synthetic-only' }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [], toolsMode, toolboxes: projectToolboxes }),
    skillsIndexFor: () => [],
    getProvider: () => ({ id: 'default', baseUrl: 'http://fixture.invalid' }),
    providerHeaders: () => ({}),
    autoRoles: () => null, servedCatalogue: async () => [],
    visionDescriptions: new Map(),
    visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    mcpOAuth: { connected: () => false },
    chatToolRouter: {
      select: async (ids) => (narrowTo
        ? { ids: narrowTo.filter((id) => ids.includes(id)), routed: true, narrowed: narrowTo.filter((id) => ids.includes(id)).length < ids.length }
        : { ids, routed: false, narrowed: false }),
    },
    DEFAULT_TOOLBOXES: ['core'],
    CONNECTOR_BOXES: new Set(['gdrive']),
    connectedBoxes: () => connected,
    toolPolicy: { mode: (_u, name) => (blockedSet.has(name) ? 'block' : 'allow') },
    requestScope: { getStore: () => ({ authn: { user } }) },
    resolveTools: (project, _model, blocked) => ({
      tools: boxes.filter((b) => project.toolboxes.includes(b.id)).flatMap((b) => b.tools).filter((x) => !blocked(x.function.name)),
      dropped: [],
    }),
    isWriteTool: () => false,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: () => ({ text: 'reduced' }),
    diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid',
    TOOL_RESULT_CAP: 8000,
    json: () => {},
    saveChats: () => {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    allToolboxes: () => boxes,
    executeToolCall: async (_project, name) => { executed.push(name); return JSON.stringify({ ok: true, tool: name }); },
    chatWideApproved: () => false,
    awaitApproval: async () => true,
    recordUsage: () => {},
    recordToolUse: () => {},
  });
  await handleChat({}, res, {
    projectId: 'fixture-project',
    chatId: 'fixture-chat',
    message,
    ...(webMode !== undefined ? { webMode } : {}),
    ...(webChip !== undefined ? { webChip } : {}),
  }, { user });
  const events = written.join('').split('\n').filter((l) => l.startsWith('data: ')).map((l) => { try { return JSON.parse(l.slice(6)); } catch { return null; } }).filter(Boolean);
  const scope = events.find((e) => e.type === 'tools_scope') || { text: '' };
  return { offered: offered || [], executed, scope, scopeIds: (scope.boxes || []).map((b) => b.id), events };
}

test('#3992 Node-deferred: webMode on (no webChip) enables tavily_search + tavily_extract, survives tool routing, and appears in tools_scope', async (t) => {
  const plain = await run(t, { webMode: 'on' });
  assert.ok(plain.offered.includes('tavily_search'), 'tavily_search offered');
  assert.ok(plain.offered.includes('tavily_extract'), 'tavily_extract offered');
  assert.deepEqual(plain.scopeIds, ['core', 'web-search'], 'tools_scope names Core and Web search');
  assert.equal(plain.scope.text, 'Core, Web search');

  const routed = await run(t, { webMode: 'on', narrowTo: ['core'] });
  assert.ok(routed.offered.includes('tavily_search'), 'routing must not drop web-search when webMode is on');
  assert.ok(routed.offered.includes('tavily_extract'), 'routing must not drop tavily_extract when webMode is on');
  assert.deepEqual(routed.scopeIds, ['core', 'web-search']);
});

test('#3992 Node-deferred: webMode auto overrides stray webChip true and webMode off still refuses web tools', async (t) => {
  const autoWithStrayChip = await run(t, { message: 'Summarise this short note for me.', webMode: 'auto', webChip: true });
  assert.equal(autoWithStrayChip.offered.includes('tavily_search'), false, 'webMode auto ignores stray webChip: true');

  const autoWebWording = await run(t, { message: 'What is the latest stable Rust release?', webMode: 'auto' });
  assert.ok(autoWebWording.offered.includes('tavily_search'));
  assert.ok(autoWebWording.offered.includes('tavily_extract'));

  const offWebWording = await run(t, { message: 'What is the latest stable Rust release?', webMode: 'off', webChip: true });
  assert.equal(offWebWording.offered.includes('tavily_search'), false);
  assert.equal(offWebWording.offered.includes('tavily_extract'), false);
});

test('#3992 Node-deferred: account without web permission + webMode on keeps web off and omits Web search from footer', async (t) => {
  const blocked = ['tavily_search', 'tavily_extract', 'tavily_research'];
  const r = await run(t, { webMode: 'on', blockedTools: blocked });
  assert.equal(r.offered.includes('tavily_search'), false, 'blocked account gets no tavily_search');
  assert.equal(r.offered.includes('tavily_extract'), false, 'blocked account gets no tavily_extract');
  assert.equal(r.scopeIds.includes('web-search'), false, 'footer must not list Web search when blocked');
  assert.equal(r.scope.text, '', 'no extra box was actually enabled');

  const narrowed = await run(t, { webMode: 'on', toolsMode: 'manual', projectToolboxes: ['core', 'offline-wikipedia'], blockedTools: blocked, narrowTo: ['core', 'web-search'] });
  assert.equal(narrowed.scopeIds.includes('web-search'), false, 'narrowed footer must not list blocked Web search');
});

test('#3992 Node-deferred: turn footer lists Google Drive only when Drive is enabled for the turn', async (t) => {
  // Drive connected, OFF in Personal tools -> never in offered tools or footer.
  const driveOff = await run(t, { webMode: 'on', connected: ['gdrive'], prefs: { personal: [], off: [] } });
  assert.equal(driveOff.offered.includes('drive_search_files'), false);
  assert.deepEqual(driveOff.scopeIds, ['core', 'web-search']);
  assert.equal(driveOff.scope.text, 'Core, Web search');

  // Drive connected, ON in Personal tools -> in offered tools AND footer (even on neutral Auto turn).
  const driveOn = await run(t, { webMode: 'auto', connected: ['gdrive'], prefs: { personal: ['gdrive'], off: [] } });
  assert.ok(driveOn.offered.includes('drive_search_files'));
  assert.deepEqual(driveOn.scopeIds, ['core', 'gdrive']);
  assert.equal(driveOn.scope.text, 'Core, Google Drive');

  // Drive connected, ON in Personal tools, but Drive tools blocked by account policy -> omitted from footer.
  const driveBlocked = await run(t, {
    webMode: 'on',
    connected: ['gdrive'],
    prefs: { personal: ['gdrive'], off: [] },
    blockedTools: ['drive_search_files', 'drive_read_file'],
  });
  assert.equal(driveBlocked.offered.includes('drive_search_files'), false);
  assert.deepEqual(driveBlocked.scopeIds, ['core', 'web-search']);
  assert.equal(driveBlocked.scope.text, 'Core, Web search');
});

test('#3992 partial account block on Node-deferred path with webMode on: blocked tool never offered, never callable, never in footer while allowed tool works', async (t) => {
  // 1. tavily_extract blocked while tavily_search allowed
  const r1 = await run(t, {
    webMode: 'on',
    blockedTools: ['tavily_extract'],
    modelToolCalls: [
      { name: 'tavily_extract', args: { urls: ['https://qa.example/a'] } },
      { name: 'tavily_search', args: { query: 'qa partial block' } },
    ],
  });
  assert.equal(r1.offered.includes('tavily_extract'), false, 'blocked tavily_extract must never be offered');
  assert.equal(r1.offered.includes('tavily_search'), true, 'allowed tavily_search must be offered');
  assert.deepEqual(r1.executed, ['tavily_search'], 'only allowed tavily_search executes even when model names tavily_extract');
  assert.equal(r1.scope.text.includes('tavily_extract'), false, 'blocked tool name never in footer');
  const blockedRes1 = r1.events.find((e) => e.type === 'tool_result' && e.name === 'tavily_extract');
  assert.ok(blockedRes1 && /not|error|blocked|allow/i.test(String(blockedRes1.text || '')), `expected refusal for tavily_extract: ${JSON.stringify(blockedRes1)}`);

  // 2. Reverse: tavily_search blocked while tavily_extract allowed (even on web-search wording!)
  const r2 = await run(t, {
    message: 'Search the web for the latest Go release notes',
    webMode: 'on',
    blockedTools: ['tavily_search'],
    modelToolCalls: [
      { name: 'tavily_search', args: { query: 'latest Go release' } },
      { name: 'tavily_extract', args: { urls: ['https://qa.example/go'] } },
    ],
  });
  assert.equal(r2.offered.includes('tavily_search'), false, 'blocked tavily_search must never be offered');
  assert.equal(r2.offered.includes('tavily_extract'), true, 'allowed tavily_extract must be offered');
  assert.deepEqual(r2.executed, ['tavily_extract'], 'only allowed tavily_extract executes even when model names tavily_search');
  assert.equal(r2.scope.text.includes('tavily_search'), false, 'blocked tool name never in footer');

  // 3. tavily_research blocked while tavily_search allowed
  const r3 = await run(t, {
    webMode: 'on',
    blockedTools: ['tavily_research'],
    modelToolCalls: [
      { name: 'tavily_research', args: { input: 'deep qa topic' } },
      { name: 'tavily_search', args: { query: 'qa search' } },
    ],
  });
  assert.equal(r3.offered.includes('tavily_research'), false, 'blocked tavily_research must never be offered');
  assert.equal(r3.offered.includes('tavily_search'), true, 'allowed tavily_search must be offered');
  assert.deepEqual(r3.executed, ['tavily_search'], 'only allowed tavily_search executes even when model names tavily_research');
  assert.equal(r3.scope.text.includes('tavily_research'), false, 'blocked tool name never in footer');

  // 4. Footer box exclusion when a box holds only the blocked tool
  const splitBoxes = [
    { id: 'core', label: 'Core', source: 'builtin', tools: [fn('get_current_time')] },
    { id: 'web-search', label: 'Web search', source: 'mcp', tools: [fn('tavily_extract')], reads: ['tavily_extract'] },
    { id: 'offline-wikipedia', label: 'Wikipedia', source: 'mcp', tools: [fn('wikipedia_search')], reads: ['wikipedia_search'] },
  ];
  const r4 = await run(t, {
    webMode: 'on',
    boxes: splitBoxes,
    toolsMode: 'manual',
    projectToolboxes: ['core', 'offline-wikipedia'],
    blockedTools: ['tavily_extract'],
    narrowTo: ['core', 'web-search', 'offline-wikipedia'],
  });
  assert.equal(r4.offered.includes('tavily_extract'), false);
  assert.equal(r4.scopeIds.includes('web-search'), false, 'box whose only tool is blocked must not appear in footer');
});
