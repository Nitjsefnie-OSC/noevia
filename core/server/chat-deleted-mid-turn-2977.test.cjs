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

function makeFrontDeps(dir, fetch, { isDeleted, executeToolCall, tools = [] }) {
  return {
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'answer-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {} }, crypto: require('node:crypto'), path, fs, fetch,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange: () => executeToolCall || (async () => 'unused'),
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only', transcripts: { appendIfLast: async () => 'deleted', deleteChat: async () => {}, isDeleted } }),
    getProject: () => ({ id: 'fixture-project', model: 'answer-model', assets: [] }),
    skillsIndexFor: () => [], getProvider: () => ({ id: 'default', baseUrl: 'http://default.invalid' }), providerHeaders: () => ({}), autoRoles: () => null,
    visionDescriptions: new Map(), visionProbe: async () => ({ supported: false, reason: 'synthetic' }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => true, mcpOAuth: { connected: () => false },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: [], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' }, requestScope: { getStore: () => ({}) },
    resolveTools: () => ({ tools, dropped: [] }), isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: () => ({ text: 'reduced' }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, json: () => {}, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [], grantContext: async raw => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, recordUsage() {}, recordToolUse() {}, executeToolCall: executeToolCall || (async () => 'unused'), awaitApproval: async () => 'deny',
  };
}

function makeRes() {
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = () => true;
  res.end = () => { res.writableEnded = true; res.emit('finish'); };
  res.destroy = () => { res.destroyed = true; res.emit('close'); };
  return res;
}

test('front configured: stopIfDeleted asks the front endpoint and ignores raw unlocked deleted-chats.json', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-front-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  // Write an unlocked tombstone file directly on disk (simulating a transient rolled-back tombstone).
  fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify(['qa-chat-2977']));
  const res = makeRes();
  let frontDeleted = false, frontCalls = 0, words = 0, over = false;
  t.after(() => { over = true; });
  const fetch = async (_url, init) => ({ ok: true, body: (async function* () {
    while (!over) {
      if (init.signal?.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });
      await wait(50);
      words += 1;
      yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: `${words} ` } }] }) + '\n\n');
    }
  })() });
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async (chat) => {
      assert.equal(chat, 'qa-chat-2977');
      frontCalls += 1;
      return frontDeleted;
    },
  }));
  let ended = false;
  const turn = Promise.resolve(handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Keep streaming.', history: [] })).finally(() => { ended = true; });
  // Wait for multiple front checks while raw deleted-chats.json holds the chat id.
  for (let i = 0; i < 150 && frontCalls < 4; i++) await wait(50);
  assert.ok(frontCalls >= 4, `expected front endpoint calls, got ${frontCalls}`);
  assert.equal(ended, false, 'unlocked deleted-chats.json must not kill a live turn when front says deleted: false');
  assert.ok(!res.destroyed);
  assert.ok(words >= 5, 'turn keeps streaming');

  // Now front confirms deleted: true (even after removing the raw disk file!).
  fs.rmSync(path.join(dir, 'deleted-chats.json'), { force: true });
  frontDeleted = true;
  for (let i = 0; i < 300 && !ended; i++) await wait(20);
  assert.equal(ended, true, 'confirmed front deleted: true must stop the turn');
  assert.equal(res.destroyed, true);
  await turn;
});

test('front configured: transient 503 busy and network errors fail safe without killing a live turn and retry', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-busy-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let calls = 0, streamCalls = 0, streamStarted = false, words = 0, over = false;
  t.after(() => { over = true; });
  const fetch = async (_url, init) => ({ ok: true, body: (async function* () {
    streamStarted = true;
    while (!over) {
      if (init.signal?.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });
      await wait(50);
      words += 1;
      yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: `${words} ` } }] }) + '\n\n');
    }
  })() });
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => {
      calls += 1;
      if (!streamStarted) {
        if (calls === 1) throw Object.assign(new Error('The project store is busy.'), { status: 503, code: 'PROJECTS_BUSY' });
        return false;
      }
      streamCalls += 1;
      if (streamCalls === 1) throw Object.assign(new Error('The project store is busy.'), { status: 503, code: 'PROJECTS_BUSY' });
      if (streamCalls === 2) throw Object.assign(new Error('ECONNREFUSED'), { status: 503, code: 'PROJECTS_BUSY' });
      if (streamCalls === 3) return false;
      return true;
    },
  }));
  let ended = false;
  const turn = Promise.resolve(handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Stay alive.', history: [] })).finally(() => { ended = true; });
  // Wait through the streaming transient 503 + ECONNREFUSED + active check.
  for (let i = 0; i < 200 && streamCalls < 3; i++) await wait(50);
  assert.equal(streamCalls, 3, `expected retries across transient streaming failures, got ${streamCalls}`);
  assert.equal(ended, false, 'transient 503/network errors must never stop a live turn');
  assert.ok(!res.destroyed);
  assert.ok(words >= 5);
  // Next watch tick returns true and stops the turn cleanly.
  for (let i = 0; i < 300 && !ended; i++) await wait(20);
  assert.equal(ended, true, 'confirmed deleted: true after retries stops the turn');
  assert.equal(res.destroyed, true);
  await turn;
});

test('front configured: overlapping 1s watch ticks do not stack concurrent front delete checks', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-overlap-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let calls = 0, inFlight = 0, maxConcurrent = 0, watchCalls = 0, streamStarted = false, over = false;
  let releaseSlow;
  const slowDone = new Promise((resolve) => { releaseSlow = resolve; });
  t.after(() => { over = true; releaseSlow?.(); });
  const fetch = async (_url, init) => ({ ok: true, body: (async function* () {
    streamStarted = true;
    while (!over) {
      if (init.signal?.aborted) throw Object.assign(new Error('aborted'), { name: 'AbortError' });
      await wait(50);
      yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'word ' } }] }) + '\n\n');
    }
  })() });
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => {
      calls += 1;
      inFlight += 1;
      maxConcurrent = Math.max(maxConcurrent, inFlight);
      try {
        if (!streamStarted) return false;
        watchCalls += 1;
        if (watchCalls === 1) {
          await slowDone;
          return false;
        }
        return true;
      } finally {
        inFlight -= 1;
      }
    },
  }));
  let ended = false;
  const turn = Promise.resolve(handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Slow front.', history: [] })).finally(() => { ended = true; });
  // Wait for the first watch tick during streaming to start and block.
  for (let i = 0; i < 200 && watchCalls < 1; i++) await wait(25);
  assert.equal(watchCalls, 1, 'first watch tick started');
  // Hold the first watch check open across >2 full 1s watch ticks!
  await wait(2200);
  assert.equal(watchCalls, 1, 'overlapping 1s ticks must not stack concurrent front checks');
  assert.equal(maxConcurrent, 1, 'at most one delete check in flight at a time');
  assert.equal(ended, false);
  releaseSlow();
  for (let i = 0; i < 300 && !ended; i++) await wait(20);
  assert.equal(ended, true, 'subsequent watch tick confirms deleted and stops turn');
  assert.equal(maxConcurrent, 1);
  assert.ok(calls >= 2);
  await turn;
});

test('front configured: a chat deleted on the front during a tool call stops before asking the model again', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-front-tool-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let frontDeleted = false, ran = 0, asked = 0;
  const fetch = async () => {
    asked += 1;
    const delta = asked === 1 ? { tool_calls: [{ index: 0, id: 'qa-1', type: 'function', function: { name: 'qa_look', arguments: '{}' } }] } : { content: 'Synthetic end.' };
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: asked === 1 ? 'tool_calls' : 'stop' }] }) + '\n\n'); })() };
  };
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => frontDeleted,
    tools: [{ type: 'function', function: { name: 'qa_look', description: 'QA', parameters: { type: 'object', properties: {} } } }],
    executeToolCall: async () => { ran += 1; frontDeleted = true; return `${CANARY} result`; },
  }));
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Look it up.', history: [] });
  assert.equal(ran, 1, 'the tool ran');
  assert.equal(asked, 1, 'front delete during tool must stop before asking the model again');
  assert.equal(res.destroyed, true);
  assert.deepEqual(holding(dir), []);
});

test('H1: barrier check after an in-flight false watch tick still catches a deletion committed mid-flight', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-h1-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let asked = 0, ran = 0, inTool = false, watchInFlight = false, frontDeleted = false;
  let notifyWatchStarted, releaseStaleWatch;
  const watchStarted = new Promise((r) => { notifyWatchStarted = r; });
  const staleWatch = new Promise((r) => { releaseStaleWatch = r; });
  t.after(() => releaseStaleWatch?.());
  const fetch = async () => {
    asked += 1;
    const delta = asked === 1
      ? { tool_calls: [{ index: 0, id: 'qa-h1', type: 'function', function: { name: 'qa_look', arguments: '{}' } }] }
      : { content: 'Should never run.' };
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: asked === 1 ? 'tool_calls' : 'stop' }] }) + '\n\n'); })() };
  };
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => {
      if (inTool && !watchInFlight) {
        // First periodic watch tick started BEFORE the chat was deleted; holds open and later resolves false.
        watchInFlight = true;
        notifyWatchStarted();
        await staleWatch;
        return false;
      }
      return frontDeleted;
    },
    tools: [{ type: 'function', function: { name: 'qa_look', description: 'QA', parameters: { type: 'object', properties: {} } } }],
    executeToolCall: async () => {
      ran += 1;
      inTool = true;
      await watchStarted;
      // Chat is deleted AFTER the in-flight watch tick began (which will resolve false).
      frontDeleted = true;
      setTimeout(() => releaseStaleWatch(), 30);
      return `${CANARY} h1`;
    },
  }));
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Run tool.', history: [] });
  assert.equal(ran, 1);
  assert.equal(asked, 1, 'fresh barrier check must catch deletion committed while prior watch check was in flight');
  assert.equal(res.destroyed, true);
  assert.deepEqual(holding(dir), []);
});

test('M1: chat deleted while approval card is open after client leaves aborts before dispatching write tool', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-m1-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let asked = 0, toolRan = 0, frontDeleted = false, resolveApproval;
  const fetch = async () => {
    asked += 1;
    const delta = asked === 1
      ? { tool_calls: [{ index: 0, id: 'qa-m1', type: 'function', function: { name: 'qa_write', arguments: '{}' } }] }
      : { content: 'Done.' };
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: asked === 1 ? 'tool_calls' : 'stop' }] }) + '\n\n'); })() };
  };
  const base = makeFrontDeps(dir, fetch, {
    isDeleted: async () => frontDeleted,
    tools: [{ type: 'function', function: { name: 'qa_write', description: 'QA write', parameters: { type: 'object', properties: {} } } }],
    executeToolCall: async () => { toolRan += 1; return 'ran'; },
  });
  const ws = {
    userId: 'synthetic-user',
    dir,
    assetDir: () => '/synthetic-only',
    transcripts: {
      read: async () => ({ history: [{ role: 'user', content: 'Write it.' }], revision: 'r1', exists: true }),
      appendIfLast: async () => 'deleted',
      deleteChat: async () => {},
      isDeleted: async () => frontDeleted,
    },
  };
  const { handleChat } = createChatHandler({
    ...base,
    createToolExchange: require('./tool-exchange.cjs').createToolExchange,
    currentWorkspace: () => ws,
    requestScope: { getStore: () => ({ workspace: { userId: 'synthetic-user' }, authn: { user: { id: 'synthetic-user' } } }) },
    isWriteTool: () => true,
    toolPolicy: { mode: () => 'ask' },
    openApproval: async ({ onCard }) => { onCard?.(true); return true; },
    awaitApproval: ({ abortSignal }) => new Promise((resolve) => {
      resolveApproval = resolve;
      abortSignal?.addEventListener('abort', () => resolve('aborted'), { once: true });
      // Client disconnects while approval card is open.
      setImmediate(() => res.emit('close'));
    }),
  });
  let cardWaited = false;
  res.once('noevia:card-wait', () => {
    cardWaited = true;
    // Delete on front right before approval arrives (well before any 1s/2s watch tick).
    frontDeleted = true;
    resolveApproval('approve');
  });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Write it.', history: [] }, { user: { id: 'synthetic-user' } });
  assert.equal(cardWaited, true, 'approval card entered post-disconnect wait');
  assert.equal(toolRan, 0, 'write tool must never run for a chat deleted while approval card was open');
  assert.equal(asked, 1);
});

test('M2: slow stopIfDeleted resolving true after res.end() never calls res.destroy()', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-m2-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let destroyCalls = 0;
  res.destroy = () => { destroyCalls += 1; res.destroyed = true; res.emit('close'); };
  let streamStarted = false, watchStarted = false, releaseSlow;
  const slow = new Promise((r) => { releaseSlow = r; });
  t.after(() => releaseSlow?.());
  const fetch = async () => ({ ok: true, body: (async function* () {
    streamStarted = true;
    // Stream for ~1.15s so the 1s watch tick starts an in-flight delete check, then finish normally.
    for (let i = 0; i < 24; i++) {
      await wait(50);
      yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'ok ' } }] }) + '\n\n');
    }
    yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }] }) + '\n\n');
  })() });
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => {
      if (streamStarted && !watchStarted) {
        watchStarted = true;
        await slow;
        return true;
      }
      return false;
    },
  }));
  res.once('finish', () => {
    // Resolve the slow in-flight check as deleted AFTER res.end() has completed.
    setTimeout(() => releaseSlow(), 20);
  });
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: 'Short turn.', history: [] });
  await wait(50);
  assert.equal(watchStarted, true, 'in-flight watch check started before turn finished');
  assert.equal(res.writableEnded, true);
  assert.equal(destroyCalls, 0, 'markChatDeleted must never destroy an already-ended response');
});

test('M3: deletedBeforeHandoff checks auto-created project chatId when body.chatId is omitted', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-m3-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  const events = [];
  res.write = (line) => { if (typeof line === 'string' && line.startsWith('data: ')) events.push(JSON.parse(line.slice(6))); return true; };
  let createdId = null, checkedIds = [], asked = 0;
  const fetch = async () => {
    asked += 1;
    return { ok: true, body: (async function* () { yield Buffer.from('data: ' + JSON.stringify({ choices: [{ delta: { content: 'nope' }, finish_reason: 'stop' }] }) + '\n\n'); })() };
  };
  const base = makeFrontDeps(dir, fetch, {
    isDeleted: async (chat) => { checkedIds.push(chat); return true; },
  });
  const { handleChat } = createChatHandler({
    ...base,
    saveChats: (_pid, list) => { createdId = list?.[0]?.id || null; },
    nativeHandoff: {
      requested: () => true,
      capabilities: () => new Set(['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner']),
      supervising: () => false,
    },
  });
  await handleChat({}, res, { projectId: 'fixture-project', message: 'No chatId.', history: [] });
  assert.ok(createdId && createdId.startsWith('p-'), `expected auto-created project chatId, got ${createdId}`);
  assert.ok(checkedIds.includes(createdId), `expected isDeleted to check auto-created chatId ${createdId}, checked: ${JSON.stringify(checkedIds)}`);
  assert.notEqual(events.at(-1)?.type, 'prepared', 'deleted auto-created chat must not hand off without deleted cap');
  assert.equal(asked, 0, 'deleted auto-created chat must not ask the model');
});

test('L1: compactOnly turn deleted during summarizeContext stops without writing context state', { timeout: 40000 }, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-deleted-l1-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const res = makeRes();
  let frontDeleted = false, summarized = 0;
  const fetch = async () => {
    summarized += 1;
    // Chat is deleted while the compaction summary LLM call is in flight.
    frontDeleted = true;
    return new Response(JSON.stringify({ choices: [{ message: { content: 'Compact summary.' }, finish_reason: 'stop' }] }), {
      status: 200,
      headers: { 'Content-Type': 'application/json' },
    });
  };
  const history = [];
  for (let i = 0; i < 12; i++) {
    history.push({ role: 'user', content: `Turn ${i}: ` + 'word '.repeat(80) });
    history.push({ role: 'assistant', content: `Reply ${i}: ` + 'answer '.repeat(80) });
  }
  const { handleChat } = createChatHandler(makeFrontDeps(dir, fetch, {
    isDeleted: async () => frontDeleted,
  }));
  await handleChat({}, res, { projectId: 'fixture-project', chatId: 'qa-chat-2977', message: '', history, compactOnly: true });
  assert.ok(summarized >= 1, 'summarizeContext ran');
  assert.equal(res.destroyed, true, 'compactOnly turn must stop when chat is deleted mid-summarization');
  const chatContextFile = path.join(dir, 'context-' + require('node:crypto').createHash('sha256').update(JSON.stringify('qa-chat-2977')).digest('hex') + '.json');
  assert.equal(fs.existsSync(chatContextFile), false, 'no chat context state file may be written for a deleted chat');
  assert.deepEqual(require('./chat-context.cjs').read(dir, 'qa-chat-2977'), {});
  const withSummary = fs.readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((e) => e.isFile() && fs.readFileSync(path.join(e.parentPath, e.name), 'utf8').includes('Compact summary.'));
  assert.deepEqual(withSummary, [], 'summary text must never be persisted for a deleted chat');
});
