'use strict';
// Per-request sampling overrides on POST /api/chat (issue #3797):
// unit tests for chat-sampling.cjs, contract test proving temperature:0 (and top_k/top_p/seed)
// reaches the upstream /v1/chat/completions body, strict 400 validation, unknown-key dropping,
// precedence (request > project.sampling > default), and proof project.sampling is never mutated.
const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');

const chatSampling = require('./chat-sampling.cjs');
const { selectSamplingParams } = require('./sampling-presets.cjs');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');

// ── Unit tests ───────────────────────────────────────────────────────────────

test('parse accepts absent, null, and boundary values for temperature/top_k/top_p/seed', () => {
  assert.deepEqual(chatSampling.parse({}), { ok: true, overrides: null });
  assert.deepEqual(chatSampling.parse(null), { ok: true, overrides: null });
  assert.deepEqual(
    chatSampling.parse({ temperature: null, top_k: null, top_p: null, seed: null }),
    { ok: true, overrides: null },
  );
  assert.deepEqual(
    chatSampling.parse({ temperature: 0, top_k: 1, top_p: 0, seed: 0 }),
    { ok: true, overrides: { temperature: 0, top_p: 0, top_k: 1, seed: 0 } },
  );
  assert.deepEqual(
    chatSampling.parse({ temperature: 2, top_k: 200, top_p: 1, seed: 4294967295 }),
    { ok: true, overrides: { temperature: 2, top_p: 1, top_k: 200, seed: 4294967295 } },
  );
  const negZero = chatSampling.parse({ temperature: -0, top_p: -0, seed: -0 });
  assert.equal(negZero.ok, true);
  assert.equal(Object.is(negZero.overrides.temperature, 0), true);
  assert.equal(Object.is(negZero.overrides.top_p, 0), true);
  assert.equal(Object.is(negZero.overrides.seed, 0), true);
});

test('parse drops unknown sampling keys', () => {
  const res = chatSampling.parse({
    temperature: 0.3,
    min_p: 0.05,
    repeat_penalty: 1.2,
    typical_p: 0.9,
    frequency_penalty: 0.5,
    sampling: { temperature: 1.9 },
  });
  assert.deepEqual(res, { ok: true, overrides: { temperature: 0.3 } });
});

test('parse strictly rejects wrong types and out-of-range values', () => {
  const bad = [
    [{ temperature: -0.01 }, 'temperature'],
    [{ temperature: 2.01 }, 'temperature'],
    [{ temperature: Number.NaN }, 'temperature'],
    [{ temperature: Number.POSITIVE_INFINITY }, 'temperature'],
    [{ temperature: '0' }, 'temperature'],
    [{ temperature: true }, 'temperature'],
    [{ temperature: [] }, 'temperature'],
    [{ temperature: {} }, 'temperature'],
    [{ top_p: -0.01 }, 'top_p'],
    [{ top_p: 1.01 }, 'top_p'],
    [{ top_p: '0.5' }, 'top_p'],
    [{ top_p: false }, 'top_p'],
    [{ top_k: 0 }, 'top_k'],
    [{ top_k: 201 }, 'top_k'],
    [{ top_k: -1 }, 'top_k'],
    [{ top_k: 1.5 }, 'top_k'],
    [{ top_k: '40' }, 'top_k'],
    [{ top_k: true }, 'top_k'],
    [{ seed: -1 }, 'seed'],
    [{ seed: 4294967296 }, 'seed'],
    [{ seed: 1.5 }, 'seed'],
    [{ seed: '42' }, 'seed'],
    [{ seed: false }, 'seed'],
  ];
  for (const [body, key] of bad) {
    const r = chatSampling.parse(body);
    assert.equal(r.ok, false, `expected failure for ${JSON.stringify(body)}`);
    assert.equal(r.key, key);
  }
});

test('apply enforces precedence request > project.sampling > auto preset / default without mutating inputs', () => {
  const proj = Object.freeze({ temperature: 0.7, top_p: 0.85, top_k: 40 });
  const base = selectSamplingParams({ routedRole: 'fast', message: 'hi', explicit: proj, autoEnabled: true });
  const merged = chatSampling.apply(base, { temperature: 0, seed: 42 }, proj);
  assert.deepEqual(merged.params, { temperature: 0, top_p: 0.85, top_k: 40, seed: 42 });
  assert.equal(merged.source, 'explicit');
  assert.deepEqual(base.params, { temperature: 0.7, top_p: 0.85, top_k: 40 });
  assert.deepEqual(proj, { temperature: 0.7, top_p: 0.85, top_k: 40 });

  const coding = selectSamplingParams({ routedRole: 'code', message: 'write code', explicit: null, autoEnabled: true });
  const mergedCoding = chatSampling.apply(coding, { temperature: 0 }, null);
  assert.deepEqual(mergedCoding.params, { temperature: 0, top_p: 0.9, repeat_penalty: 1.05 });
  assert.equal(mergedCoding.source, 'auto');

  const general = selectSamplingParams({ routedRole: 'fast', message: 'hi', explicit: null, autoEnabled: true });
  assert.equal(general.source, 'none');
  const mergedGeneral = chatSampling.apply(general, { temperature: 0, seed: 7 }, null);
  assert.deepEqual(mergedGeneral.params, { temperature: 0, seed: 7 });
  assert.equal(mergedGeneral.source, 'explicit');
});

// ── Contract & persistence tests through createChatHandler ───────────────────

const HAS_DAV_WASM = fs.existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM)
  || process.env.DAV_PARSE_WASM_REQUIRED === '1';

const CATALOGUE = [{ name: 'synthetic-chat-model' }];

function createHarness(t, { project = null } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-chat-sampling-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const upstream = [];
  const fetch = async (url, init) => {
    upstream.push({ url: String(url), body: init?.body ? JSON.parse(init.body) : null });
    return { ok: false, status: 500, json: async () => ({}), text: async () => '', body: null };
  };
  const rows = { default: { id: 'default', label: 'Synthetic Local', baseUrl: 'http://fixture.invalid' } };
  let lastJson = null;
  const { handleChat } = createChatHandler({
    modelManager: { enabled: false },
    reasoningEffort: require('./reasoning-effort.cjs'),
    authService: { audit() {}, diaryEnabled: () => false },
    crypto,
    path,
    fs,
    fetch,
    HISTORY_CAP: 20,
    DEFAULT_PROVIDER_ID: 'default',
    createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: (id) => (project && id === project.id ? project : null),
    skillsIndexFor: () => [],
    getProvider: (id) => rows[id],
    providerHeaders: () => ({}),
    autoRoles: () => ({ fast: 'synthetic-chat-model', smart: 'synthetic-chat-model' }),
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
    requestScope: { getStore: () => ({ authn: { user: { id: 'synthetic-user', role: 'member' } }, workspace: { userId: 'synthetic-user' } }) },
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
    lastLoadedModel: () => 'synthetic-chat-model',
    classifyFastOrSmart: async () => 'fast',
    servedCatalogue: async () => CATALOGUE,
    modelsInstalled: async () => CATALOGUE,
    missingRoles: () => [],
    staleRolesError: () => null,
    allToolboxes: () => [],
    grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false,
    awaitApproval: async () => 'deny',
    recordUsage() {},
    recordToolUse() {},
    executeToolCall: async () => '',
    json: (_res, status, payload) => { lastJson = { status, payload }; },
  });

  async function sendTurn(body) {
    upstream.length = 0;
    lastJson = null;
    const req = { method: 'POST', url: '/api/chat', socket: { remoteAddress: '127.0.0.1' }, headers: {} };
    const res = new EventEmitter();
    res.writableEnded = false;
    res.writeHead = () => {};
    res.write = () => {};
    res.end = () => {
      res.writableEnded = true;
      res.emit('finish');
    };
    await handleChat(req, res, body, { user: { id: 'synthetic-user', role: 'member' } });
    return { json: lastJson, upstream: [...upstream] };
  }

  return { sendTurn };
}

test('contract: temperature:0 and seed reach the upstream body and unknown keys are dropped', { skip: !HAS_DAV_WASM && 'dav-parse.wasm not built' }, async (t) => {
  const plainProject = {
    id: 'qa-proj-plain',
    name: 'QA Plain Project',
    routing: 'manual',
    model: 'synthetic-chat-model',
    assets: [],
    toolboxes: [],
    files: [],
  };
  const { sendTurn } = createHarness(t, { project: plainProject });

  // Plain turn: no sampling keys sent (models.ini default applies)
  const plain = await sendTurn({ message: 'hi', projectId: plainProject.id, chatId: 'qa-s1', history: [] });
  assert.equal(plain.json, null);
  assert.equal(plain.upstream.length, 1);
  assert.equal('temperature' in plain.upstream[0].body, false);
  assert.equal('top_k' in plain.upstream[0].body, false);
  assert.equal('top_p' in plain.upstream[0].body, false);
  assert.equal('seed' in plain.upstream[0].body, false);

  // Per-request overrides reach upstream body; unknown keys are dropped
  const over = await sendTurn({
    message: 'hi',
    projectId: plainProject.id,
    chatId: 'qa-s1',
    history: [],
    temperature: 0,
    top_k: 1,
    top_p: 0.5,
    seed: 42,
    min_p: 0.1,
    repeat_penalty: 1.3,
    typical_p: 0.8,
  });
  assert.equal(over.json, null);
  assert.equal(over.upstream.length, 1);
  assert.equal(over.upstream[0].body.temperature, 0);
  assert.equal(over.upstream[0].body.top_k, 1);
  assert.equal(over.upstream[0].body.top_p, 0.5);
  assert.equal(over.upstream[0].body.seed, 42);
  assert.equal('min_p' in over.upstream[0].body, false);
  assert.equal('repeat_penalty' in over.upstream[0].body, false);
  assert.equal('typical_p' in over.upstream[0].body, false);

  // Invalid values return 400 before hitting upstream
  for (const bad of [
    { temperature: 2.5 },
    { temperature: -0.1 },
    { temperature: '0' },
    { top_k: 0 },
    { top_k: 201 },
    { top_k: 1.5 },
    { top_p: -0.1 },
    { top_p: 1.1 },
    { seed: -1 },
    { seed: 4294967296 },
    { seed: '42' },
  ]) {
    const res = await sendTurn({ message: 'hi', projectId: plainProject.id, chatId: 'qa-s1', history: [], ...bad });
    assert.equal(res.json?.status, 400, `expected 400 for ${JSON.stringify(bad)}`);
    assert.equal(res.json?.payload?.code, chatSampling.INVALID_CODE);
    assert.equal(res.upstream.length, 0, 'upstream must not be called on 400');
  }
});

test('persistence: per-request sampling overrides project.sampling for one turn and leaves project.sampling unchanged', { skip: !HAS_DAV_WASM && 'dav-parse.wasm not built' }, async (t) => {
  const project = {
    id: 'qa-proj-sampling',
    name: 'QA Sampling Project',
    routing: 'manual',
    model: 'synthetic-chat-model',
    assets: [],
    toolboxes: [],
    files: [],
    sampling: { temperature: 0.7, top_p: 0.9 },
  };
  const { sendTurn } = createHarness(t, { project });

  // Override turn: request temperature:0 and seed:123 win over project.sampling; top_p:0.9 inherits from project
  const r1 = await sendTurn({
    message: 'hi',
    projectId: project.id,
    chatId: 'qa-s2',
    history: [],
    temperature: 0,
    seed: 123,
  });
  assert.equal(r1.json, null);
  assert.equal(r1.upstream.length, 1);
  assert.equal(r1.upstream[0].body.temperature, 0);
  assert.equal(r1.upstream[0].body.top_p, 0.9);
  assert.equal(r1.upstream[0].body.seed, 123);

  // Project object itself is untouched
  assert.deepEqual(project.sampling, { temperature: 0.7, top_p: 0.9 });

  // Subsequent plain turn uses original project.sampling with no leaked seed
  const r2 = await sendTurn({
    message: 'hi again',
    projectId: project.id,
    chatId: 'qa-s2',
    history: [],
  });
  assert.equal(r2.json, null);
  assert.equal(r2.upstream.length, 1);
  assert.equal(r2.upstream[0].body.temperature, 0.7);
  assert.equal(r2.upstream[0].body.top_p, 0.9);
  assert.equal('seed' in r2.upstream[0].body, false);
});
