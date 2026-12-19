'use strict';
// noevia#4222: every Diary-space privacy check in chat.cjs uses diary-scope.cjs isDiarySpace
// (trimmed, Unicode case-folded, fail-closed) so Diary / DIARY / Diary-notes / whitespace-padded
// variants are never recorded, titled, supervised, multimodal-indexed, or treated as non-Diary
// on hand-off or write decline, while a non-Diary space still records, titles and supervises.
// Synthetic fixtures only; no real Diary data.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const grantFixture = require('../tests/server/chat-grant-fixture.cjs');

const hasWasm = fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM);
const skipWasm = !hasWasm && process.env.DAV_PARSE_WASM_REQUIRED !== '1' ? 'dav-parse.wasm not built' : false;
const DIARY_VARIANTS = [
  'Diary',
  'DIARY',
  'Diary-notes',
  'diaryX',
  '  diary  ',
  '  Diary-notes  ',
  '\tDIARY\n',
  '\u0085Diary-notes',
  '\u00A0Diary-notes\u2003',
  '\uFEFFDiary',
  '\u200BDiary',
  'D\u200Biary',
  'Di\u00ADary',
  '\uFF24\uFF29\uFF21\uFF32\uFF39',
  '\uFF44iary',
  'D\u0130ARY',
  'D\u0130ary-notes',
];

const sse = (obj) => `data: ${JSON.stringify(obj)}\n\n`;
const sayFrames = (text = 'Synthetic reply.') => [
  { choices: [{ delta: { content: text } }] },
  { choices: [{ delta: {}, finish_reason: 'stop' }] },
];

test('source pin: chat.cjs has no raw case-sensitive spaceId.startsWith("diary") checks left', () => {
  const src = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  assert.equal(/spaceId\??\.startsWith\(['"]diary['"]\)/.test(src), false, 'raw startsWith("diary") still in chat.cjs');
  assert.ok(src.includes("require('./diary-scope.cjs').isDiarySpace(spaceId)"), 'chat.cjs must use diary-scope.cjs isDiarySpace');
});

async function runNodeTurn(t, {
  spaceId,
  chatId = 'qa-chat-4222',
  project = { id: 'qa-project', name: 'QA Project', model: 'qa-model', routing: 'manual', toolboxes: ['core'], files: [] },
  turns = null,
  handoff = null,
  caps = [],
  supervising = false,
  multimodalOn = false,
  withWriteTool = false,
  titleSave = null,
  stepSupervision = null,
} = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-4222-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const user = { id: 'qa-user', role: 'admin' };
  const workspace = {
    userId: user.id,
    dir,
    assertActive() {},
    assetDir: () => path.join(dir, 'assets'),
    transcripts: { appendIfLast: async () => 'saved' },
  };
  const store = { workspace: { userId: user.id }, authn: { user } };
  const requestScope = { getStore: () => store, run: (_s, fn) => fn() };

  const state = {
    events: [],
    requests: [],
    ragCalls: [],
    titlesSaved: [],
    supervisorCalls: 0,
    diaryUpstreamCalls: 0,
    logged: [],
    turns: turns ? [...turns] : [sayFrames()],
  };

  const origLog = console.log;
  console.log = (line) => state.logged.push(String(line));
  t.after(() => { console.log = origLog; });

  const fetch = async (url, options = {}) => {
    if (String(url).startsWith('http://qa-diary.invalid')) {
      state.diaryUpstreamCalls += 1;
      return new Response(sayFrames('Synthetic diary reply.').map(sse).join(''), { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
    }
    const parsed = JSON.parse(options.body);
    state.requests.push(parsed);
    // Title generation request is non-streaming JSON.
    if (parsed.stream === false) {
      return new Response(JSON.stringify({ choices: [{ message: { content: 'Synthetic Title' } }] }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }
    const next = state.turns.shift() || sayFrames();
    return new Response(next.map(sse).join(''), { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
  };

  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (line) => { if (typeof line === 'string' && line.startsWith('data: ')) state.events.push(JSON.parse(line.slice(6))); return true; };
  res.end = () => { if (res.writableEnded) return; res.writableEnded = true; process.nextTick(() => { res.emit('finish'); res.emit('close'); }); };

  const chatTitles = {
    save: (...args) => { state.titlesSaved.push(args); if (titleSave) titleSave(...args); },
    autoNamed: () => false,
  };

  const supervisor = stepSupervision ?? {
    enabled: () => true,
    decide: async () => { state.supervisorCalls += 1; return { action: 'continue' }; },
  };

  const tools = withWriteTool
    ? ['synthetic_write', 'synthetic_read'].map((name) => ({ type: 'function', function: { name, parameters: { type: 'object' } } }))
    : [];

  const handler = createChatHandler({
    fs, path, crypto, fetch,
    reasoningEffort: require('./reasoning-effort.cjs'),
    createToolExchange,
    rag: { filesContext: async (_pid, _files, _msg, _uid, _onPlaced, opts) => { state.ragCalls.push(opts); return null; } },
    prefill: { recordSample() {} },
    reduceToolResult: require('./tool-result-reduce.cjs').reduceToolResult,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', DIARY_BASE: 'http://qa-diary.invalid', TOOL_RESULT_CAP: 8000,
    authService: { audit() {}, diaryEnabled: () => true },
    toolPolicy: { mode: (_u, _t, write) => (write ? 'ask' : 'allow') },
    modelManager: { enabled: false },
    requestScope, currentWorkspace: () => workspace,
    json: (r, code, payload) => { state.json = { code, payload }; r.end(); },
    getProject: (id) => (project && id === project.id ? project : null),
    getProvider: () => ({ id: 'default', baseUrl: 'http://qa-llama.invalid/v1', label: 'Local' }),
    providerHeaders: () => ({}),
    saveChats() {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    autoRoles: () => null,
    lastLoadedModel: () => 'qa-model',
    classifyFastOrSmart: async () => 'fast',
    servedCatalogue: async () => [],
    modelsInstalled: async () => [],
    missingRoles: () => [],
    staleRolesError: () => null,
    visionProbe: { probe: async () => true },
    visionDescriptions: new Map(),
    skillsIndexFor: () => [],
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    DEFAULT_TOOLBOXES: ['core'],
    CONNECTOR_BOXES: new Set(['gdrive']),
    connectedBoxes: () => [],
    allToolboxes: () => [{ id: 'core', name: 'Core' }],
    resolveTools: () => ({ tools, dropped: [] }),
    isWriteTool: (name) => name === 'synthetic_write',
    executeToolCall: async (_p, name) => `ran ${name}`,
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    chatWideApproved: () => false,
    grantContext: async (raw) => grantFixture.context(raw, { holder: { kind: 'absent' } }),
    awaitApproval: async () => 'deny',
    recordUsage() {},
    recordToolUse() {},
    diaryExtras: require('./diary-extras.cjs'),
    chatTitles,
    stepSupervision: supervisor,
    multimodalEnabled: () => multimodalOn,
    nativeHandoff: handoff ? {
      requested: () => true,
      capabilities: () => new Set(caps),
      supervising: () => supervising,
    } : null,
  });

  const req = { headers: {} };

  try {
    await handler.handleChat(req, res, {
      spaceId,
      projectId: project?.id,
      chatId,
      message: 'Synthetic message for 4222',
      history: [],
    }, { user });
  } finally {
    if (!res.writableEnded) res.end();
  }
  await new Promise((resolve) => setImmediate(resolve));

  return { dir, state };
}

test('native hand-off sites (:782 record, :1887 supervise, :1889 diaryTurn, :2011 title, :2012 declineEndsReply) fail closed for all Diary variants and keep recording non-Diary', { skip: skipWasm }, async (t) => {
  const baseCaps = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner'];

  for (const spaceId of DIARY_VARIANTS) {
    // Without the 'diary' capability, diaryTurn (:1889) refuses native hand-off.
    const noCap = await runNodeTurn(t, { spaceId, handoff: true, caps: baseCaps, supervising: true });
    assert.notEqual(noCap.state.events.at(-1)?.type, 'prepared', `${JSON.stringify(spaceId)} must not hand off without diary cap`);
    assert.ok(noCap.state.logged.includes('[chat] native executor not used for this turn: diary'), `${JSON.stringify(spaceId)} must log diary refusal`);
    assert.equal(noCap.state.titlesSaved.length, 0, `${JSON.stringify(spaceId)} must not be titled on Node fallback`);
    assert.equal(fs.existsSync(path.join(noCap.dir, 'partial-replies')), false, `${JSON.stringify(spaceId)} must not write partial record`);

    // With the 'diary' capability, prepared frame carries record=false, title.enabled=false, declineEndsReply=false, no supervise.
    const handed = await runNodeTurn(t, { spaceId, handoff: true, caps: [...baseCaps, 'diary'], supervising: true });
    const frame = handed.state.events.at(-1);
    assert.equal(frame?.type, 'prepared', `${JSON.stringify(spaceId)} hands off with diary cap`);
    assert.equal('supervise' in frame, false, `${JSON.stringify(spaceId)}: supervise must be omitted`);
    assert.equal(frame.chat.title.enabled, false, `${JSON.stringify(spaceId)}: title.enabled must be false`);
    assert.equal(frame.turn.record, false, `${JSON.stringify(spaceId)}: record must be false`);
    assert.equal(frame.turn.declineEndsReply, false, `${JSON.stringify(spaceId)}: declineEndsReply must be false`);
  }

  // Control: a non-Diary space IS recorded, titled, supervised, and hands off without 'diary' cap.
  for (const spaceId of ['work-notes', 'free', 'my-diary']) {
    const plain = await runNodeTurn(t, { spaceId, handoff: true, caps: baseCaps, supervising: true });
    const frame = plain.state.events.at(-1);
    assert.equal(frame?.type, 'prepared', `${spaceId} hands off normally`);
    assert.equal(frame.supervise, true, `${spaceId}: supervise enabled`);
    assert.equal(frame.chat.title.enabled, true, `${spaceId}: title.enabled true`);
    assert.equal(frame.turn.record, true, `${spaceId}: record true`);
    assert.equal(frame.turn.declineEndsReply, true, `${spaceId}: declineEndsReply true`);
  }
});

test('Node path sites (:690 multimodal, :782 record, :2171 declineEndsReply, :3092 stepSupervision, :3181 chatTitles) fail closed for Diary variants and stay active for non-Diary', { skip: skipWasm }, async (t) => {
  const projectWithFiles = {
    id: 'qa-project',
    name: 'QA Project',
    model: 'qa-model',
    routing: 'manual',
    toolboxes: ['core'],
    files: [{ name: 'note.txt', content: 'synthetic project note' }],
  };

  // :690 multimodal + :3181 title + :782 record (partial-replies)
  for (const spaceId of [
    'Diary', 'DIARY', 'Diary-notes', '  Diary-notes  ', '\u0085Diary-notes',
    '\uFEFFDiary', '\u200BDiary', 'D\u200Biary', '\uFF24\uFF29\uFF21\uFF32\uFF39', '\uFF44iary', 'D\u0130ARY',
  ]) {
    const { dir, state } = await runNodeTurn(t, { spaceId, project: projectWithFiles, multimodalOn: true });
    assert.equal(state.ragCalls.length, 1, `${JSON.stringify(spaceId)} ran text rag`);
    assert.equal(Boolean(state.ragCalls[0]?.images), false, `${JSON.stringify(spaceId)}: multimodal images must be off`);
    assert.equal(state.titlesSaved.length, 0, `${JSON.stringify(spaceId)}: title must not be saved`);
    assert.equal(state.events.some((e) => e.type === 'title'), false, `${JSON.stringify(spaceId)}: no title event`);
    assert.equal(fs.existsSync(path.join(dir, 'partial-replies')), false, `${JSON.stringify(spaceId)}: no partial-replies record written`);
  }

  // Control: non-Diary space gets multimodal, title, and record.
  const control = await runNodeTurn(t, { spaceId: 'work-notes', project: projectWithFiles, multimodalOn: true });
  assert.equal(control.state.ragCalls[0]?.images, true, 'work-notes: multimodal images enabled');
  assert.equal(control.state.titlesSaved.length, 1, 'work-notes: title saved');
  assert.equal(control.state.events.some((e) => e.type === 'title'), true, 'work-notes: title event emitted');

  // :3092 stepSupervision (a read tool triggers a second round; supervisor runs only for non-Diary)
  const readCallTurn = [
    { choices: [{ delta: { tool_calls: [{ index: 0, id: 'c1', function: { name: 'synthetic_read', arguments: '{}' } }] } }] },
    { choices: [{ delta: {}, finish_reason: 'tool_calls' }] },
  ];
  for (const spaceId of ['Diary', 'DIARY', 'Diary-notes', '  Diary-notes  ', 'D\u0130ARY']) {
    let supervised = 0;
    await runNodeTurn(t, {
      spaceId,
      withWriteTool: true,
      turns: [readCallTurn, sayFrames('Done.')],
      stepSupervision: { enabled: () => true, decide: async () => { supervised += 1; return { action: 'continue' }; } },
    });
    assert.equal(supervised, 0, `${JSON.stringify(spaceId)}: stepSupervision must be skipped`);
  }
  let controlSupervised = 0;
  await runNodeTurn(t, {
    spaceId: 'work-notes',
    withWriteTool: true,
    turns: [readCallTurn, sayFrames('Done.')],
    stepSupervision: { enabled: () => true, decide: async () => { controlSupervised += 1; return { action: 'continue' }; } },
  });
  assert.equal(controlSupervised, 1, 'work-notes: stepSupervision runs');

  // :2171 declineEndsReply (declining a write ends reply for work-notes, continues for Diary variants)
  const writeCallTurn = [
    { choices: [{ delta: { tool_calls: [{ index: 0, id: 'w1', function: { name: 'synthetic_write', arguments: '{}' } }] } }] },
    { choices: [{ delta: {}, finish_reason: 'tool_calls' }] },
  ];
  for (const spaceId of ['Diary', 'DIARY', 'Diary-notes', '  Diary-notes  ', 'D\u0130ARY']) {
    const { state } = await runNodeTurn(t, {
      spaceId,
      withWriteTool: true,
      turns: [writeCallTurn, sayFrames('Continued after decline.')],
    });
    assert.equal(state.events.some((e) => e.type === 'paused' && e.reason === 'declined'), false, `${JSON.stringify(spaceId)}: declineEndsReply must be false`);
    assert.equal(state.requests.filter((r) => r.stream !== false).length, 2, `${JSON.stringify(spaceId)}: second round ran`);
  }
  const declinedControl = await runNodeTurn(t, {
    spaceId: 'work-notes',
    withWriteTool: true,
    turns: [writeCallTurn, sayFrames('Must not run.')],
  });
  assert.equal(declinedControl.state.events.some((e) => e.type === 'paused' && e.reason === 'declined'), true, 'work-notes: declineEndsReply ends reply');
  assert.equal(declinedControl.state.requests.filter((r) => r.stream !== false).length, 1, 'work-notes: no second round after decline');
});

test('non-string non-nullish spaceId is refused early with 400 (fail closed, #4222)', { skip: skipWasm }, async (t) => {
  for (const bad of [1, 0, true, false, {}, ['diary']]) {
    const { dir, state } = await runNodeTurn(t, { spaceId: bad });
    assert.equal(state.json?.code, 400, `${JSON.stringify(bad)} must return 400`);
    assert.equal(state.json?.payload?.error, 'spaceId must be a string', `${JSON.stringify(bad)} error wording`);
    assert.equal(state.requests.length, 0, `${JSON.stringify(bad)}: no upstream request`);
    assert.equal(state.ragCalls.length, 0, `${JSON.stringify(bad)}: no rag`);
    assert.equal(state.titlesSaved.length, 0, `${JSON.stringify(bad)}: no title`);
    assert.equal(fs.existsSync(path.join(dir, 'partial-replies')), false, `${JSON.stringify(bad)}: no partial-replies`);
  }
  // Nullish spaceId remains valid (ordinary project/free chat).
  for (const ok of [undefined, null]) {
    const { state } = await runNodeTurn(t, { spaceId: ok });
    assert.equal(state.json, undefined, `${String(ok)} must not be refused`);
    assert.equal(state.titlesSaved.length, 1, `${String(ok)} still titles normally`);
  }
});

test('real lowercase "diary" space still routes to the Diary companion without recording or titling', { skip: skipWasm }, async (t) => {
  const globalCalls = [];
  t.mock.method(globalThis, 'fetch', async (url) => {
    globalCalls.push(String(url));
    const body = new ReadableStream({
      start(c) {
        c.enqueue(new TextEncoder().encode(sse({ type: 'delta', text: 'Synthetic diary.' })));
        c.enqueue(new TextEncoder().encode(sse({ type: 'done' })));
        c.close();
      },
    });
    return new Response(body, { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
  });
  const { dir, state } = await runNodeTurn(t, { spaceId: 'diary' });
  assert.deepEqual(globalCalls, ['http://qa-diary.invalid/v1/chat/completions'], 'exact "diary" proxies to Diary companion');
  assert.equal(state.titlesSaved.length, 0, 'exact "diary" is never titled');
  assert.equal(fs.existsSync(path.join(dir, 'partial-replies')), false, 'exact "diary" is never recorded');
});
