'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { EventEmitter } = require('node:events');
const { loadActiveVerified, formatSystemBlock } = require('./constitution.cjs');
const { createChatHandler } = require('./chat.cjs');
const { createToolboxes } = require('./toolboxes.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');

function sha256Hex(text) {
  return crypto.createHash('sha256').update(text).digest('hex');
}

function seedConstitution(dataDir, content, { tamper = false, filename = '1-synth.md', activeSeq = 1 } = {}) {
  const cRoot = path.join(dataDir, 'constitution');
  fs.mkdirSync(path.join(cRoot, 'versions'), { recursive: true });
  const sha = sha256Hex(content);
  fs.writeFileSync(path.join(cRoot, 'versions', '1-synth.md'), tamper ? 'TAMPERED' : content);
  fs.writeFileSync(
    path.join(cRoot, 'index.json'),
    JSON.stringify({
      active_seq: activeSeq,
      versions: [{ seq: 1, sha256: sha, author_id: 'admin', created_at: 1000, summary: 'init', filename }],
      events: [],
    }),
  );
  return sha;
}

test('loadActiveVerified verifies Tier 1 hash and fails closed on corrupt/traversal/non-ENOENT', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-const-core-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const cRoot = path.join(dir, 'constitution');

  // Absent index.json -> null.
  assert.equal(loadActiveVerified(cRoot), null);

  // Valid pinned snapshot.
  const body = 'Rule 1: Protect private data.';
  const sha = seedConstitution(dir, body);
  const loaded = loadActiveVerified(cRoot);
  assert.deepEqual(loaded, { seq: 1, sha256: sha, content: body });
  assert.ok(formatSystemBlock(loaded).startsWith(`Core Constitution (Tier 1, v1, sha256:${sha}`));

  // Tampered snapshot -> HASH_MISMATCH.
  seedConstitution(dir, body, { tamper: true });
  assert.throws(() => loadActiveVerified(cRoot), (err) => err && err.code === 'HASH_MISMATCH');

  // Traversal filename -> HASH_MISMATCH.
  for (const bad of ['../index.json', './1-synth.md', 'sub/1-synth.md', '/etc/passwd', '']) {
    seedConstitution(dir, body, { filename: bad });
    assert.throws(() => loadActiveVerified(cRoot), (err) => err && err.code === 'HASH_MISMATCH', `bad=${bad}`);
  }

  // active_seq=null with non-empty versions -> CORRUPT_INDEX.
  seedConstitution(dir, body, { activeSeq: null });
  assert.throws(() => loadActiveVerified(cRoot), (err) => err && err.code === 'CORRUPT_INDEX');

  // Invalid UTF-8 bytes pinned with matching SHA-256 -> HASH_MISMATCH.
  const badUtf8 = Buffer.from([0xff, 0xfe, 0xfd]);
  const badSha = crypto.createHash('sha256').update(badUtf8).digest('hex');
  fs.writeFileSync(path.join(cRoot, 'versions', '1-bad.md'), badUtf8);
  fs.writeFileSync(
    path.join(cRoot, 'index.json'),
    JSON.stringify({
      active_seq: 1,
      versions: [{ seq: 1, sha256: badSha, author_id: 'admin', created_at: 1000, summary: 'bad', filename: '1-bad.md' }],
      events: [],
    }),
  );
  assert.throws(() => loadActiveVerified(cRoot), (err) => err && err.code === 'HASH_MISMATCH');

  // Non-ENOENT read error (e.g. broken symlink or directory / EACCES) -> CORRUPT_INDEX.
  fs.rmSync(path.join(cRoot, 'index.json'));
  fs.mkdirSync(path.join(cRoot, 'index.json'));
  assert.throws(() => loadActiveVerified(cRoot), (err) => err && err.code === 'CORRUPT_INDEX');
});

async function runCoreChat(t, { tamper = false, bodyText = 'Hello' } = {}) {
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-const-chat-'));
  const userDir = path.join(dataDir, 'users', 'qa-user');
  fs.mkdirSync(userDir, { recursive: true });
  t.after(() => fs.rmSync(dataDir, { recursive: true, force: true }));

  const tier1 = 'Rule 1: Never expose secrets.';
  const sha = seedConstitution(dataDir, tier1, { tamper });
  fs.writeFileSync(
    path.join(userDir, 'account-instructions.json'),
    JSON.stringify({ text: 'Prefer short bullet replies.', style: 'default', language: '' }),
  );

  const user = { id: 'qa-user', role: 'admin' };
  const workspace = { userId: user.id, dir: userDir, assertActive() {}, assetDir: () => path.join(userDir, 'assets'), transcripts: { appendIfLast: async () => 'saved' } };
  const store = { workspace: { userId: user.id }, authn: { user } };
  const requestScope = { getStore: () => store, run: (_s, fn) => fn() };
  const toolbox = createToolboxes({
    serverRemote: () => false,
    boxes: [],
    driveTools: { box: { id: 'gdrive', tools: [] }, connected: () => false, execute: async () => '' },
    offered: () => false,
    mcpBoxes: () => [],
    mcpTools: () => new Map(),
    prefill: { budgetFor: () => null, rateFor: () => 0 },
    requestScope,
    scope: requestScope,
    documentSources: { notice: () => '' },
    workspace: () => ({ dir: userDir }),
  });

  const requests = [];
  let jsonReply = null;
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = () => true;
  res.end = () => { if (res.writableEnded) return; res.writableEnded = true; process.nextTick(() => { res.emit('finish'); res.emit('close'); }); };

  const fetch = async (_url, options) => {
    requests.push(JSON.parse(options.body));
    const body = `data: ${JSON.stringify({ choices: [{ delta: { content: 'ok' } }] })}\n\ndata: [DONE]\n\n`;
    return new Response(body, { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
  };

  const { handleChat } = createChatHandler({
    dataDir,
    fs,
    path,
    crypto,
    fetch,
    reasoningEffort: require('./reasoning-effort.cjs'),
    createToolExchange,
    rag: { filesContext: async () => null },
    prefill: { recordSample() {} },
    reduceToolResult: require('./tool-result-reduce.cjs').reduceToolResult,
    HISTORY_CAP: 20,
    DEFAULT_PROVIDER_ID: 'default',
    DIARY_BASE: 'http://qa-diary.invalid',
    TOOL_RESULT_CAP: 8000,
    authService: { audit() {}, diaryEnabled: () => false },
    toolPolicy: { mode: (_u, _t, write) => (write ? 'ask' : 'allow') },
    modelManager: { enabled: true, load: async () => ({ ok: true }), health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'qa-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    requestScope,
    currentWorkspace: () => workspace,
    json: (_r, status, payload) => { jsonReply = { status, payload }; res.end(); },
    getProject: () => null,
    getProvider: () => ({ id: 'default', baseUrl: 'http://qa-engine.invalid', label: 'QA engine' }),
    providerHeaders: () => ({ 'Content-Type': 'application/json' }),
    saveChats() {},
    endpointApproved: () => true,
    diaryHeaders: () => ({}),
    diaryExtras: require('./diary-extras.cjs'),
    autoRoles: () => ({ fast: 'qa-model', smart: 'qa-model' }),
    lastLoadedModel: () => 'qa-model',
    classifyFastOrSmart: async () => 'fast',
    servedCatalogue: async () => [{ name: 'qa-model', loaded: true }],
    modelsInstalled: async () => ['qa-model'],
    missingRoles: () => [],
    staleRolesError: () => null,
    visionProbe: async () => ({ supported: false, reason: 'none' }),
    visionDescriptions: new Map(),
    skillsIndexFor: () => [],
    chatSkillRouter: { select: async () => ({ loaded: [] }) },
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    ...toolbox,
    oauthServerIds: () => new Set(),
    accountReady: () => true,
    chatWideApproved: () => false,
    awaitApproval: async () => 'approve',
    recordUsage() {},
    recordToolUse() {},
    sourceWaitMs: 0,
  });

  const req = new EventEmitter();
  req.headers = {};
  await requestScope.run(store, () => handleChat(req, res, { message: bodyText, history: [], model: 'qa-model' }, { user }));
  return { sha, tier1, requests, jsonReply };
}

const hasMatchingWasm = (() => {
  try {
    const lock = fs.readFileSync(path.join(__dirname, 'dav-parse.lock'), 'utf8');
    const m = lock.match(/DAV_PARSE_WASM_SHA256=([0-9a-f]{64})/);
    const file = process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM;
    if (!m || !fs.existsSync(file)) return false;
    return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex') === m[1];
  } catch {
    return false;
  }
})();

test('Core chat.cjs checks constitution before side effects and pushes Tier 1 ahead of Tier 2', () => {
  const src = fs.readFileSync(path.join(__dirname, 'chat.cjs'), 'utf8');
  const iLoad = src.indexOf("require('./constitution.cjs').loadActiveVerified(");
  const iDiary = src.indexOf("if(body?.spaceId==='diary-extras'");
  assert.ok(iLoad > 0 && iDiary > iLoad, 'loadActiveVerified must run before diary-extras / side effects');
  const iTier1 = src.indexOf("sysParts.push(require('./constitution.cjs').formatSystemBlock(verifiedConstitution))");
  const iTier2 = src.indexOf('if (accountPart) sysParts.push(accountPart);');
  assert.ok(iTier1 > 0 && iTier2 > iTier1, 'Tier 1 must be pushed into sysParts strictly ahead of Tier 2');
});

test('Core chat path prepends verified Tier 1 ahead of Tier 2', { skip: !hasMatchingWasm && process.env.DAV_PARSE_WASM_REQUIRED !== '1' ? 'matching dav-parse.wasm not present' : false }, async (t) => {
  const { sha, tier1, requests, jsonReply } = await runCoreChat(t);
  assert.equal(jsonReply, null, 'must not return error');
  assert.equal(requests.length, 1, 'sent exactly one model request');
  // reasoningEffort.requestBody() may prepend a fixed app-authored hint system message at messages[0];
  // verify Tier 1 starts its system message and precedes Tier 2 with no user/account content ahead of it.
  const sysIdx = requests[0].messages.findIndex((m) => m.role === 'system' && m.content.startsWith(`Core Constitution (Tier 1, v1, sha256:${sha}`));
  assert.ok(sysIdx >= 0, JSON.stringify(requests[0].messages));
  for (let i = 0; i < sysIdx; i += 1) {
    assert.equal(requests[0].messages[i].role, 'system');
    assert.ok(!requests[0].messages[i].content.includes('Prefer short bullet replies.'));
  }
  const sys = requests[0].messages[sysIdx].content;
  const i1 = sys.indexOf(tier1);
  const i2 = sys.indexOf('Prefer short bullet replies.');
  assert.ok(i1 >= 0 && i2 > i1, `Tier 1 must precede Tier 2: ${sys}`);
});

test('Core chat path fails closed with 500 HASH_MISMATCH and makes zero model calls', async (t) => {
  const { requests, jsonReply } = await runCoreChat(t, { tamper: true });
  assert.deepEqual(requests, [], 'model must never be called on HASH_MISMATCH');
  assert.ok(jsonReply, 'returned error JSON');
  assert.equal(jsonReply.status, 500);
  assert.equal(jsonReply.payload.code, 'HASH_MISMATCH');
});
