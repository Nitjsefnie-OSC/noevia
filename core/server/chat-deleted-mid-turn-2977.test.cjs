'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// noevia#2977: a chat deleted while it answers. The turn stops, the model is let go, and nothing of the reply is on disk
// again. The client reads on all the time. Synthetic words only; no model is loaded.
const test = require('node:test'), assert = require('node:assert/strict');
const fs = require('node:fs'), path = require('node:path'), os = require('node:os');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const CANARY = 'CANARY-deleted-2977';
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const holding = (dir) => fs.readdirSync(dir, { recursive: true, withFileTypes: true })
  .filter((e) => e.isFile() && fs.readFileSync(path.join(e.parentPath, e.name), 'utf8').includes(CANARY)).map((e) => e.name);

test('deleting a chat stops its running turn and the model, and nothing comes back', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-turn-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = new EventEmitter();
  res.writeHead = () => {}; res.write = () => true; res.end = () => { res.writableEnded = true; res.emit('finish'); };
  res.destroy = () => { res.destroyed = true; res.emit('close'); };
  let words = 0, over = false;
  t.after(() => { over = true; });
  const fetch = async (_url, init) => ({ ok: true, body: (async function* () {
    while (!over) {
      if (init.signal?.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });
      await wait(50);
      const text = words === 0 ? CANARY : (words * 2654435761 % 4294967296).toString(36);
      words += 1;
      yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: text + ' ' } }] }) + '\n\n');
    }
  })() });
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange: () => async () => 'unused',
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only', transcripts: { appendIfLast: async () => 'deleted', deleteChat: async () => {} } }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: async () => ({ supported: false, reason: 'synthetic' }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools: [], dropped: [] }), isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {}, executeToolCall: async () => 'unused', awaitApproval: async () => 'deny',
  });
  let ended = false;
  const turn = Promise.resolve(handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Go on without end.', history: [] })).finally(() => { ended = true; });
  for (let i = 0; i < 150 && !holding(dir).length; i++) await wait(100);
  assert.ok(holding(dir).length, 'the reply so far was saved once');
  assert.equal(ended, false);
  // What the store's delete leaves: the tombstone, and none of the chat's files.
  fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify(['qa-chat-2977']));
  for (const e of fs.readdirSync(dir, { recursive: true, withFileTypes: true })) if (e.isFile() && e.name !== 'deleted-chats.json') fs.rmSync(path.join(e.parentPath, e.name));
  for (let i = 0; i < 500 && !ended; i++) { assert.deepEqual(holding(dir), []); await wait(20); }
  assert.equal(ended, true, 'the turn goes on for a deleted chat');
  await turn;
  const asked = words; await wait(300);
  assert.ok(words <= asked + 1, 'the model is let go');
  assert.deepEqual(holding(dir), []);
});

test('a chat deleted while a tool runs: the model is not asked again, nothing is written, and the turn ends without a fault', { timeout: 40000 }, async (t) => {
  for (const remove of [false, true]) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-tool-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
    const res = new EventEmitter();
    res.writeHead = () => {}; res.write = () => true; res.end = () => { res.writableEnded = true; res.emit('finish'); };
    res.destroy = () => { res.destroyed = true; res.emit('close'); };
    let ran = 0, asked = 0;
    const fetch = async () => {
      asked += 1;
      const delta = asked === 1 ? { tool_calls: [{ index: 0, id: 'qa-1', type: 'function', function: { name: 'qa_look', arguments: '{}' } }] } : { content: 'Synthetic end.' };
      return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: asked === 1 ? 'tool_calls' : 'stop' }] }) + '\n\n'); })() };
    };
    const { handleChat } = createChatHandler({
      modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
      reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
      HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange: () => async () => { ran += 1; if (remove) fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify(['qa-chat-2977'])); return `${CANARY} result`; },
      currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only', transcripts: { appendIfLast: async () => 'deleted', deleteChat: async () => {} } }),
      getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
      skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
      visionDescriptions: new Map(), visionProbe: async () => ({ supported: false, reason: 'synthetic' }),
      chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
      chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
      toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({}) },
      resolveTools: () => ({ tools: [{ type: 'function', function: { name: 'qa_look', description: 'QA', parameters: { type: 'object', properties: {} } } }], dropped: [] }), isWriteTool: () => false,
      rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
      DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
      lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
      allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {}, executeToolCall: async () => { ran += 1; if (remove) fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify(['qa-chat-2977'])); return `${CANARY} result`; }, awaitApproval: async () => 'deny',
    });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Look it up.', history: [] });
    assert.equal(ran, 1, 'the tool ran');
    assert.equal(asked, remove ? 1 : 2, remove ? 'asked again for a deleted chat' : 'the turn goes on');
    assert.equal(!!res.destroyed, remove);
    if (remove) assert.deepEqual(holding(dir), []);
  }
});
