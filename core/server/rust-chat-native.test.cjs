'use strict';
// Track R8 (rust-chat-native.cjs): the hand-off of a prepared turn to the front's native executor, and its tool bridges.
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path'), crypto = require('node:crypto');
const { EventEmitter } = require('node:events');
const native = require('./rust-chat-native.cjs');
const { createChatHandler } = require('./chat.cjs');
const { createToolboxes } = require('./toolboxes.cjs');
const { createDriveTools } = require('./gdrive-tools.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const grantFixture = require('../tests/server/chat-grant-fixture.cjs');

const SECRET = 'qa-front-secret-0123456789abcdef';

// One synthetic turn through the real handleChat: a manual project, the local default provider, a scripted engine.
async function runTurn(t, { handoff = null, requested = false, caps = [], supervising = false, frames, headersFor = () => ({}), project: extra = {}, before = () => {}, headers = {}, deps = {}, history = [], boxes = {}, body: extraBody = {}, onRes = () => {} } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-native-handoff-'));
  // L38 F8: personal boxes come from a project list, a turn pick or a saved opt-in, not from a connected Drive or the message's
  // wording. This test is about what happens once the box is on offer, so this person has opted in.
  fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: { personal: ['gdrive', 'diary', 'storage-files', 'nextcloud-files', 'nextcloud-notes', 'nextcloud-calendar', 'nextcloud-mail'] } }));
  before(dir);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const user = { id: 'qa-user', role: 'admin' };
  const project = { id: 'qa-project', name: 'QA Project', model: 'qa-model', routing: 'manual', toolboxes: ['core'], files: [], ...extra };
  const workspace = { userId: user.id, dir, assertActive() {}, assetDir: () => path.join(dir, 'assets'), transcripts: { appendIfLast: async () => 'saved' } };
  const store = { workspace: { userId: user.id }, authn: { user } };
  const requestScope = { getStore: () => store, run: (_s, fn) => fn() };
  const accounts = { forUser: () => ({ drive: { state: () => ({ state: 'connected' }) } }) };
  const driveTools = { ...createDriveTools({ accounts }), execute: async () => 'QA Drive result' };
  const toolbox = createToolboxes({ serverRemote: () => false, boxes: [driveTools.box], driveTools, offered: (id) => id !== 'gdrive', mcpBoxes: () => [], mcpTools: () => new Map(),
    prefill: { budgetFor: () => null, rateFor: () => 0 }, requestScope, scope: requestScope, documentSources: { notice: () => '' }, workspace: () => ({ dir }), ...boxes });
  const events = [], requests = [];
  const res = new EventEmitter();
  res.writeHead = () => {};
  res.write = (line) => { if (line.startsWith('data: ')) events.push(JSON.parse(line.slice(6))); return true; };
  res.end = () => { if (res.writableEnded) return; res.writableEnded = true; process.nextTick(() => { res.emit('finish'); res.emit('close'); }); };
  onRes(res);
  const fetch = async (_url, options) => {
    requests.push(JSON.parse(options.body));
    const body = frames.map((f) => `data: ${JSON.stringify(f)}\n\n`).join('');
    return new Response(body, { status: 200, headers: { 'Content-Type': 'text/event-stream' } });
  };
  const handler = createChatHandler({
    fs, path, crypto, fetch, reasoningEffort: require('./reasoning-effort.cjs'), createToolExchange,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: require('./tool-result-reduce.cjs').reduceToolResult,
    HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', DIARY_BASE: 'http://qa-diary.invalid', TOOL_RESULT_CAP: 8000,
    authService: { audit() {}, diaryEnabled: () => false }, toolPolicy: { mode: (_u, _t, write) => (write ? 'ask' : 'allow') },
    modelManager: { enabled: true, load: async () => ({ ok: true }), health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'qa-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) },
    requestScope, currentWorkspace: () => workspace, json() {}, getProject: (id) => (id === project.id ? project : null),
    getProvider: () => ({ id: 'default', baseUrl: 'http://qa-engine.invalid', label: 'QA engine' }), providerHeaders: (p) => ({ 'Content-Type': 'application/json', ...headersFor(p) }),
    saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}), diaryExtras: require('./diary-extras.cjs'),
    autoRoles: () => null, lastLoadedModel: () => null, classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [], modelsInstalled: async () => [],
    missingRoles: () => [], staleRolesError: () => null, visionProbe: async () => ({ supported: false, reason: 'none' }), visionDescriptions: new Map(), skillsIndexFor: () => [],
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, chatToolRouter: { select: async (ids) => ({ ids, routed: false }) },
    ...toolbox, ...(typeof deps.wrapResolve === 'function' ? { resolveTools: deps.wrapResolve(toolbox.resolveTools) } : {}), oauthServerIds: () => new Set(), accountReady: () => true,
    grantContext: async (raw) => grantFixture.context(raw, { holder: { kind: 'absent' } }), chatWideApproved: () => false, awaitApproval: async () => 'approve',
    recordUsage() {}, recordToolUse() {}, sourceWaitMs: 0,
    nativeHandoff: handoff || (requested ? { requested: () => true, capabilities: () => new Set(caps), supervising: () => supervising } : null),
    ...deps,
  });
  const req = { headers: { ...headers } };
  await handler.handleChat(req, res, { message: 'QA hello', projectId: project.id, chatId: 'qa-chat-1', history, ...extraBody }, { user });
  await new Promise((resolve) => setImmediate(resolve));
  return { events, requests, req };
}
// The context meter and the first-token time carry the clock; everything else must match exactly.
const stable = (events) => events.map(({ updatedAt: _clock, timeToFirstToken: _first, ...rest }) => rest);
const answer = [{ choices: [{ delta: { content: 'QA answer.' } }] }, { choices: [{ delta: {}, finish_reason: 'stop' }] }];

test('the hand-off header is honoured only on a relayed turn with the per-start secret, and removed either way', () => {
  const handoff = native.createHandoff({ secret: SECRET, relayed: () => true });
  const asked = (value) => { const req = { headers: value === undefined ? {} : { [native.HANDOFF_HEADER]: value } }; return [handoff.requested(req), native.HANDOFF_HEADER in req.headers]; };
  assert.deepEqual(asked(SECRET), [true, false]);
  assert.deepEqual(asked(`${SECRET}x`), [false, false]);
  assert.deepEqual(asked('1'), [false, false]);
  assert.deepEqual(asked(undefined), [false, false]);
  assert.deepEqual(native.createHandoff({ secret: '' }).requested({ headers: { [native.HANDOFF_HEADER]: '' } }), false);
  // A request that did not come through the front's relay (rust-chat-turn.cjs) never hands off, whatever it carries.
  const direct = { headers: { [native.HANDOFF_HEADER]: SECRET } };
  assert.equal(native.createHandoff({ secret: SECRET }).requested(direct), false);
  assert.equal(native.HANDOFF_HEADER in direct.headers, false);
  // A browser's copy joined to the front's ("a, b") is not the secret.
  assert.equal(handoff.requested({ headers: { [native.HANDOFF_HEADER]: `x, ${SECRET}` } }), false);
  assert.equal(native.createHandoff({ secret: SECRET, supervising: () => { throw Error('unreadable'); } }).supervising(), true, 'an unreadable flag counts as on');
});

test('a turn the native executor can run ends after its preparation with the prepared state, and asks the engine nothing', async (t) => {
  const plain = await runTurn(t, { frames: answer });
  const handed = await runTurn(t, { requested: true, frames: answer });
  assert.equal(handed.requests.length, 0);
  const last = handed.events[handed.events.length - 1];
  assert.equal(last.type, 'prepared');
  assert.equal(last.v, native.PREPARED_VERSION);
  // The events before it are the ones Node sends before its rounds, in the same order.
  const before = handed.events.slice(0, -1).map((e) => e.type);
  assert.deepEqual(before, plain.events.slice(0, before.length).map((e) => e.type));
  assert.deepEqual(before, ['meta', 'telemetry', 'status', 'status', 'tools_scope']);
  // The wire is what the engine got in the same turn without the hand-off.
  assert.deepEqual(last.messages, plain.requests[0].messages);
  assert.deepEqual(last.tools, plain.requests[0].tools);
  assert.equal(last.model, 'qa-model');
  assert.equal(last.upstreamUrl, 'http://qa-engine.invalid/v1/chat/completions');
  assert.deepEqual(last.provider, { id: 'default', label: 'QA engine', localEngine: false, capabilities: null });
  assert.equal(JSON.stringify(last).includes('apiKey'), false);
  assert.ok(last.writes.includes('drive_trash_file') && !last.writes.includes('drive_read_file'));
  assert.deepEqual(last.chat.title, { chatId: 'qa-chat-1', listId: 'qa-project', firstMessage: 'QA hello', firstReply: true, enabled: false });
  assert.deepEqual(last.turn, { message: 'QA hello', spaceId: null, projectId: 'qa-project', declineEndsReply: true, record: true, streamIdleMs: 120000,
    sources: { reply: [], injected: [] }, compactOnly: false });
  assert.equal(last.chat.grantScope, 'project:qa-project');
  assert.ok(Number.isFinite(last.startedAt) && last.startedAt <= Date.now());
  assert.equal(last.managerEnabled, true);
  assert.equal(last.modelLease, false, 'this test manager grants no lease');
});

test('a turn with injected knowledge files hands off with what the attribution after the reply needs (#1793)', async (t) => {
  const files = [{ name: 'qa-notes.txt', content: 'QA ORCHID-42 notes', attachment: { id: 'qa-att-1' } }, { name: 'qa-placed.txt', content: 'QA placed' },
    { name: 'qa-unread.txt', content: '', document: { state: 'failed' } }];
  const placed = [{ file: 'qa-placed.txt', body: '[Page 3]\nQA placed text', kind: 'excerpt', score: 0.51234 }];
  const injected = [{ file: 'qa-placed.txt', body: 'QA placed text', kind: 'file' }, { file: 'qa-notes.txt', body: 'QA ORCHID-42 notes', kind: 'file' },
    { file: 'qa-unread.txt', body: 'QA unread', kind: 'file' }, { file: 'qa-notes.txt', body: 'QA excerpt', kind: 'excerpt' }, { file: 'qa-notes.txt', body: null, kind: 'file' }];
  const rag = { filesContext: async (_id, _readable, _q, _u, onPlaced) => { onPlaced(placed, injected); return 'QA files block'; } };
  const handed = await runTurn(t, { requested: true, frames: answer, project: { files }, deps: { rag } });
  const last = handed.events[handed.events.length - 1];
  assert.equal(last.type, 'prepared', 'injected sources no longer keep the turn in Node');
  const sources = require('./chat-sources.cjs');
  assert.deepEqual(last.turn.sources.reply, sources.buildSources(placed, files));
  assert.equal(last.turn.sources.reply[0].page, 3);
  assert.deepEqual(last.turn.sources.injected, [
    { file: 'qa-notes.txt', text: 'QA ORCHID-42 notes', item: sources.buildSources([injected[1]], files)[0] },
    { file: 'qa-unread.txt', text: 'QA unread', item: null },
    { file: 'qa-notes.txt', text: '', item: sources.buildSources([injected[4]], files)[0] },
  ]);
  // The reply's first `sources` event went out before the cut, as without the hand-off.
  assert.deepEqual(handed.events.find((e) => e.type === 'sources')?.sources, last.turn.sources.reply);
});

// A project image source (chat.cjs projectImages): a synthetic 1x1 PNG in the project's asset directory.
const QA_PNG = Buffer.from('89504e470d0a1a0a0000000d494844520000000100000001080600000' + '01f15c4890000000d4944415478da63f8ffff3f0005fe02fea7d6a4c10000000049454e44ae426082', 'hex');
const imageProject = { assets: [{ id: 'qa-asset-1', name: 'qa-image.png', mime: 'image/png' }] };
const withImage = (bytes = QA_PNG) => (dir) => { fs.mkdirSync(path.join(dir, 'assets'), { recursive: true }); fs.writeFileSync(path.join(dir, 'assets', 'qa-asset-1'), bytes); };
const statusIds = (events) => events.filter((e) => e.type === 'status').map((e) => e.id);

test('a turn whose attached image the answering model can see hands off with the image parts on its last user message', async (t) => {
  const deps = { visionProbe: async () => ({ supported: true }) };
  const plain = await runTurn(t, { frames: answer, project: imageProject, before: withImage(), deps });
  const handed = await runTurn(t, { requested: true, frames: answer, project: imageProject, before: withImage(), deps });
  const last = handed.events.at(-1);
  assert.equal(last.type, 'prepared', 'attached images no longer keep the turn in Node');
  assert.equal(handed.requests.length, 0);
  assert.deepEqual(last.messages, plain.requests[0].messages, 'the wire is what the engine got without the hand-off');
  assert.deepEqual(last.messages.at(-1), { role: 'user', content: [
    { type: 'text', text: `QA hello\n\n(Attached images: ${require('./quoted-name.cjs').quotedNames(['qa-image.png'])})` },
    { type: 'image_url', image_url: { url: `data:image/png;base64,${QA_PNG.toString('base64')}` } }] });
  assert.deepEqual(handed.events.slice(0, -1).map((e) => e.type), ['meta', 'telemetry', 'status', 'status', 'tools_scope']);
  assert.deepEqual(statusIds(handed.events), ['readingImages', 'generating']);
});

// #1726: a project image retrieval found (multimodal RAG), not attached by the turn (turnImageIds names none).
const retrievedProject = { ...imageProject, files: [{ name: 'qa-image.png', attachment: { id: 'qa-att-1' }, content: 'QA chart: 3 bars.' }] };
const retrievedHit = { file: 'qa-image.png', hash: 'img:qa-att-1', score: 0.9, meta: { assetId: 'qa-asset-1' } };
const retrieving = (supported) => ({ multimodalEnabled: () => true, visionProbe: async () => (supported ? { supported: true } : { supported: false, reason: 'QA engine has no image input.' }),
  rag: { filesContext: async (_id, _readable, _question, _user, onPlaced, options) => { onPlaced([], []); options?.onImages?.({ hits: [retrievedHit], indexed: [retrievedHit] }); return null; } } });

test('a turn with retrieved images hands off only to a front naming retrieved-images, the images already on the wire (#1726, R15)', async (t) => {
  for (const supported of [true, false]) {
    const deps = retrieving(supported);
    const body = { turnImageIds: [] };
    const plain = await runTurn(t, { frames: answer, project: retrievedProject, before: withImage(), deps, body });
    const logged = [];
    const log = console.log;
    console.log = (line) => logged.push(String(line));
    let kept;
    try { kept = await runTurn(t, { requested: true, caps: ['skills', 'once', 'provenance', 'more-tools'], frames: answer, project: retrievedProject, before: withImage(), deps, body }); } finally { console.log = log; }
    assert.equal(kept.requests.length, 1, 'Node ran the turn');
    assert.ok(logged.includes('[chat] native executor not used for this turn: retrieved-images'), String(supported));
    const handed = await runTurn(t, { requested: true, caps: ['retrieved-images'], frames: answer, project: retrievedProject, before: withImage(), deps, body });
    const last = handed.events.at(-1);
    assert.equal(last.type, 'prepared');
    assert.equal(handed.requests.length, 0);
    assert.deepEqual(last.messages, plain.requests[0].messages, 'the wire is what the engine got without the hand-off');
    const content = JSON.stringify(last.messages);
    if (supported) assert.ok(content.includes('(Retrieved images: ') && content.includes(`data:image/png;base64,${QA_PNG.toString('base64')}`), 'the image parts are on the wire');
    else assert.ok(!content.includes('data:image/png') && content.includes('qa-image.png'), 'the model that cannot see gets text, not the image');
  }
});

test('a turn whose attached image the model cannot see hands off without it, with the warning and the note sent before the cut', async (t) => {
  const deps = { visionProbe: async () => ({ supported: false, reason: 'QA engine has no image input.' }) };
  const plain = await runTurn(t, { frames: answer, project: imageProject, before: withImage(), deps });
  const handed = await runTurn(t, { requested: true, frames: answer, project: imageProject, before: withImage(), deps });
  const last = handed.events.at(-1);
  assert.equal(last.type, 'prepared');
  assert.deepEqual(last.messages, plain.requests[0].messages);
  assert.ok(last.messages.every((m) => typeof m.content === 'string'), 'Node cleared the image');
  assert.match(last.messages[0].content, /image input is currently unavailable for qa-model: QA engine has no image input\./);
  assert.deepEqual(handed.events.filter((e) => e.type === 'warning').map((e) => e.text), ['Images were not read. QA engine has no image input.']);
  assert.deepEqual(handed.events.slice(0, -1).map((e) => e.type), plain.events.slice(0, handed.events.length - 1).map((e) => e.type));
});

test('a turn whose prepared frame would be longer than the front reads stays in Node (frame-size)', async (t) => {
  const deps = { visionProbe: async () => ({ supported: true }) };
  // Base64 makes 3 bytes 4: these bytes alone make the frame longer than PREPARED_CAP.
  const big = Buffer.alloc(Math.ceil(native.PREPARED_CAP * 0.75) + 64, 0x51);
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept;
  try { kept = await runTurn(t, { requested: true, frames: answer, project: imageProject, before: withImage(big), deps }); } finally { console.log = log; }
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.equal(kept.requests.length, 1, 'Node ran the turn');
  assert.equal(kept.requests[0].messages.at(-1).content[1].image_url.url.length, 'data:image/png;base64,'.length + Math.ceil(big.length / 3) * 4);
  assert.ok(logged.includes('[chat] native executor not used for this turn: frame-size'));
});

test('injectedSources keeps the part of a file the attribution reads, and refuses a name that is not text', () => {
  const long = 'é'.repeat(30000) + '😀';
  const out = native.injectedSources({ injected: [{ file: 'qa-a.txt', body: long, kind: 'file' }], placed: [], readable: [{ name: 'qa-a.txt', content: 'x' }], reply: [] });
  assert.equal(out.injected[0].text.length, require('./chat-sources.cjs').ATTRIBUTE_MAX);
  assert.deepEqual(native.injectedSources({}), { reply: [], injected: [] });
  const base = { chatIdNotText: false, deleted: false, diary: false, compactOnly: false, providerId: 'default', defaultProviderId: 'default', machine: false, external: false,
    chatgpt: false, routeTarget: false, authorized: false, images: false, messages: [], skills: false, provenance: false, framingReasoner: false, narrowed: false, gate: false,
    supervision: false, injected: false, pageSave: false };
  assert.equal(native.refusal(base), null);
  assert.equal(native.refusal({ ...base, injected: true }), 'injected-sources');
});

test('an injected entry whose name is not text keeps the turn in Node', async (t) => {
  const rag = { filesContext: async (_id, _r, _q, _u, onPlaced) => { onPlaced([], [{ file: 42, body: 'QA AA-11', kind: 'file' }]); return 'QA block'; } };
  const handed = await runTurn(t, { requested: true, frames: answer, project: { files: [{ name: 'qa-a.txt', content: 'QA' }] }, deps: { rag } });
  assert.notEqual(handed.events[handed.events.length - 1].type, 'prepared');
  assert.equal(handed.requests.length, 1, 'Node ran the turn');
});

test('a turn whose text holds a character the executor cannot read (U+10F800..U+10FFFF) stays in Node', async (t) => {
  assert.equal(native.reservedText(JSON.stringify({ a: 'QA \u{10F800}' })), true);
  assert.equal(native.reservedText(JSON.stringify({ a: 'QA \u{10FFFF}' })), true);
  assert.equal(native.reservedText(JSON.stringify({ a: 'QA \u{10F7FF} \ud83d\ude00 \udbfe' })), false, 'a lone surrogate is readable');
  assert.equal(native.reservedText(undefined), true);
  const rag = { filesContext: async (_id, _r, _q, _u, onPlaced) => { onPlaced([], [{ file: 'qa-a.txt', body: 'QA \u{10FABC} text', kind: 'file' }]); return 'QA block \u{10FABC}'; } };
  const handed = await runTurn(t, { requested: true, frames: answer, project: { files: [{ name: 'qa-a.txt', content: 'QA' }] }, deps: { rag } });
  assert.notEqual(handed.events[handed.events.length - 1].type, 'prepared');
  assert.equal(handed.requests.length, 1, 'Node ran the turn');
  const plain = await runTurn(t, { requested: true, frames: answer, project: { files: [{ name: 'qa-a.txt', content: 'QA' }] } });
  assert.equal(plain.events[plain.events.length - 1].type, 'prepared');
});

test('a compaction-only turn (the Compact action) is handed off with its flag and no turn record', async (t) => {
  const history = [{ role: 'user', content: 'QA earlier question' }, { role: 'assistant', content: 'QA earlier answer' }];
  const handed = await runTurn(t, { requested: true, frames: answer, history, body: { compactOnly: true } });
  const last = handed.events[handed.events.length - 1];
  assert.equal(last.type, 'prepared');
  assert.equal(last.turn.compactOnly, true);
  assert.equal(last.turn.record, false, 'chat.cjs keeps no turn record for a compaction');
  assert.equal(handed.requests.length, 0);
});

test('the prepared frame says the front holds the model lease and runs the title, and Node takes no lease of its own', async (t) => {
  const leases = [];
  const manager = { enabled: true, load: async () => ({ ok: true }), acquireLease: async (model) => { leases.push(model); return null; },
    health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'qa-model', loaded: true, recipe_options: { ctx_size: 32768 } }] } }) };
  const titles = { save() { throw Error('Node must not save the title of a handed-off turn'); }, autoNamed: () => true };
  const history = [{ role: 'user', content: 'QA first question' }, { role: 'assistant', content: 'QA first answer' }];
  const handed = await runTurn(t, { requested: true, frames: answer, history, deps: { modelManager: manager, chatTitles: titles } });
  const last = handed.events.at(-1);
  assert.equal(last.type, 'prepared');
  assert.equal(last.modelLease, true);
  assert.equal(last.managerEnabled, true);
  assert.deepEqual(last.chat.title, { chatId: 'qa-chat-1', listId: 'qa-project', firstMessage: 'QA first question', firstReply: false, enabled: true });
  assert.deepEqual(leases, [], 'the lease is the front\'s from the cut: this process asked the gate for none');
  assert.equal(handed.requests.length, 0);
  // The same turn without the hand-off takes the lease here, as always.
  await runTurn(t, { frames: answer, history, deps: { modelManager: manager } });
  assert.deepEqual(leases, ['qa-model']);
});

test('a refusal input that throws keeps the turn in Node instead of failing it', async (t) => {
  const plain = await runTurn(t, { frames: answer });
  const egress = require('./provider-egress.cjs');
  const validate = egress.validateToolArguments;
  t.after(() => { egress.validateToolArguments = validate; });
  const throwing = [
    ['supervising', { handoff: { requested: () => true, supervising: () => { throw Error('QA flag store down'); } } }],
    ['stream guard', { requested: true, before: () => { egress.validateToolArguments = () => { throw Error('QA schema broken'); }; } }],
  ];
  for (const [what, options] of throwing) {
    const logged = [], warned = [];
    const log = console.log, warn = console.warn;
    console.log = (line) => logged.push(String(line));
    console.warn = (...a) => warned.push(a.join(' '));
    let kept;
    try { kept = await runTurn(t, { frames: answer, ...options }); } finally { console.log = log; console.warn = warn; egress.validateToolArguments = validate; }
    assert.deepEqual(stable(kept.events), stable(plain.events), what);
    assert.equal(kept.requests.length, 1, what);
    assert.ok(logged.includes('[chat] native executor not used for this turn: refusal-input'), what);
    assert.ok(warned.some((line) => line.startsWith('[chat] native executor refusal inputs could not be read: QA ')), what);
  }
});

test('a turn it cannot run goes on in Node, exactly as without the request', async (t) => {
  const plain = await runTurn(t, { frames: answer });
  const egress = require('./provider-egress.cjs');
  const guarded = { before: () => { egress.__setStreamGuardEnabledForTests(true); egress.setToolArgumentSchema('drive_read_file', { type: 'object' }); } };
  t.after(() => { egress.setToolArgumentSchema('drive_read_file', null); egress.__setStreamGuardEnabledForTests(false); });
  for (const [why, options] of [['step-supervision', { supervising: true }], ['provider-key', { headersFor: () => ({ Authorization: 'Bearer qa-key' }) }],
    ['stream-guard', guarded]]) {
    const logged = [];
    const log = console.log;
    console.log = (line) => logged.push(String(line));
    let kept;
    try { kept = await runTurn(t, { requested: true, frames: answer, ...options }); } finally { console.log = log; }
    assert.deepEqual(stable(kept.events), stable(plain.events), why);
    if (why === 'stream-guard') { egress.setToolArgumentSchema('drive_read_file', null); egress.__setStreamGuardEnabledForTests(false); }
    assert.equal(kept.requests.length, 1, why);
    assert.ok(logged.includes(`[chat] native executor not used for this turn: ${why}`), why);
  }
  // Not asked, or asked with the wrong value: nothing differs either, and the header is gone.
  for (const headers of [{}, { [native.HANDOFF_HEADER]: 'qa-guess' }]) {
    const asked = await runTurn(t, { handoff: native.createHandoff({ secret: SECRET, relayed: () => true }), frames: answer, headers });
    assert.deepEqual(stable(asked.events), stable(plain.events));
    assert.equal(native.HANDOFF_HEADER in asked.req.headers, false);
  }
});

test('refusal names the first part of the turn the native executor does not do yet', () => {
  const base = { diary: false, compactOnly: false, providerId: 'default', defaultProviderId: 'default', machine: false, external: false, chatgpt: false,
    routeTarget: false, authorized: false, attachedImages: 0, retrievedImages: false, messages: [{ role: 'user', content: 'x' }], provenance: false,
    framingReasoner: false, narrowed: false, gate: false, supervision: false, injected: false, pageSave: false };
  assert.equal(native.refusal(base), null);
  const cases = [['diary', { diary: true }], ['provider', { providerId: 'qa-cloud' }], ['provider', { machine: true }],
    ['provider', { external: true }], ['provider', { chatgpt: true }], ['provider', { routeTarget: true }], ['provider-key', { authorized: true }],
    ['retrieved-images', { retrievedImages: true }], ['retrieved-images', { retrievedImages: true, attachedImages: 1 }],
    ['images', { messages: [{ role: 'user', content: [{ type: 'input_audio', input_audio: { data: 'QA' } }] }] }],
    ['images', { messages: [{ role: 'user', content: [{ type: 'text', text: 'x' }, { type: 'image_url', image_url: 'data:image/png;base64,QQ==' }] }] }],
    ['images', { messages: [{ role: 'user', content: [{ type: 'image_url', image_url: { url: 42 } }] }] }],
    ['images', { messages: [{ role: 'user', content: [{ type: 'text', text: null }] }] }],
    ['images', { messages: [{ role: 'user', content: [null] }] }], ['images', { messages: [{ role: 'user', content: [['x']] }] }],
    ['images', { messages: [{ role: 'assistant', content: null }] }], ['images', { messages: [{ role: 'user', content: { type: 'text', text: 'x' } }] }],
    ['skills', { skills: true }],
    ['provenance', { provenance: true }], ['framing-reasoner', { framingReasoner: true }], ['narrowed-tools', { narrowed: true }], ['tool-gate', { gate: true }],
    ['step-supervision', { supervision: true }], ['injected-sources', { injected: true }], ['page-save', { pageSave: true }],
    ['deleted', { deleted: true }], ['stream-guard', { streamGuard: true }], ['chat-id', { chatIdNotText: true }], ['diary-recovery', { diaryRecovery: true }]];
  for (const [why, change] of cases) assert.equal(native.refusal({ ...base, ...change }), why, JSON.stringify(change));
  // Attached images the answering model is handed (text and image parts on the last user message) are the executor's.
  const parts = [{ type: 'text', text: 'QA hello\n\n(Attached images: "qa-image.png")' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,QQ==' } }];
  assert.equal(native.refusal({ ...base, attachedImages: 1, messages: [{ role: 'system', content: 'QA' }, { role: 'user', content: parts }] }), null);
  assert.equal(native.refusal({ ...base, messages: [{ role: 'user', content: [] }] }), null, 'an empty list carries nothing the executor cannot');
});

test('a plain provider row hands off only to a front naming providers, with the frame facts it checks (council p8-3)', () => {
  const base = { diaryExternal: false, diary: false, compactOnly: false, providerId: 'qa-provider', defaultProviderId: 'default', machine: false, external: false, chatgpt: false,
    routeTarget: false, authorized: true, attachedImages: 0, retrievedImages: false, messages: [{ role: 'user', content: 'x' }], provenance: false,
    framingReasoner: false, narrowed: false, gate: false, supervision: false, injected: false, pageSave: false };
  // Without the capability: as before (the row, then its key).
  assert.equal(native.refusal(base), 'provider');
  assert.equal(native.refusal({ ...base, providers: 'yes' }), 'provider', 'only true names it');
  assert.deepEqual(native.refusals({ ...base, authorized: true }), ['provider', 'provider-key']);
  // With it (and turn-fence so the bridge enforces per-call Diary rules, #4217): the row and its key are the front's.
  assert.equal(native.plainProviderRow({ ...base, providers: true }), false, 'turnFenceCap is required (#4217)');
  assert.equal(native.refusal({ ...base, providers: true }), 'provider');
  const named = { ...base, providers: true, turnFenceCap: true };
  assert.equal(native.plainProviderRow(named), true);
  assert.equal(native.refusal(named), null);
  assert.equal(native.refusal({ ...named, authorized: false }), null);
  // Never a machine, an external row, the sign-in provider or a route target; never the default row's key.
  // (noevia#4217: plain custom rows with diaryExternal !== false are now accepted because the bridge enforces per-call Diary rules.)
  for (const change of [{ machine: true }, { external: true }, { chatgpt: true }, { routeTarget: true }, { turnFenceCap: false }, { turnFenceCap: undefined }]) {
    assert.equal(native.plainProviderRow({ ...named, ...change }), false, JSON.stringify(change));
    assert.equal(native.refusal({ ...named, ...change }), 'provider', JSON.stringify(change));
  }
  for (const diaryExternal of [true, false, undefined, null]) {
    assert.equal(native.plainProviderRow({ ...named, diaryExternal }), true, `diaryExternal=${String(diaryExternal)}`);
    assert.equal(native.refusal({ ...named, diaryExternal }), null, `diaryExternal=${String(diaryExternal)}`);
  }
  const local = { ...named, providerId: 'default' };
  assert.equal(native.plainProviderRow(local), false);
  assert.equal(native.refusal(local), 'provider-key');
  assert.equal(native.refusal({ ...local, authorized: false }), null);
  assert.equal(native.plainProviderRow(null), false);
  // Every other reason still keeps the turn here.
  assert.equal(native.refusal({ ...named, diary: true }), 'diary');
  assert.equal(native.refusal({ ...named, provenance: true }), 'provenance');

  // The frame: no manager, no lease, no title, and the hosted limit.
  const title = { chatId: 'qa-chat', listId: null, firstMessage: 'QA', firstReply: '', enabled: true };
  const turn = { startedAt: 1, model: 'qa-model', effort: 'default', providerId: 'qa-provider', providerLabel: 'QA provider',
    upstreamUrl: 'https://qa-provider.example/v1/chat/completions', limitScope: 'qa', messages: [], tools: [], routes: [], writes: [], public: [],
    automaticOnlyWrites: [], managerEnabled: true, modelLease: true, chatId: 'qa-chat', contextId: 'qa-chat', chatKey: 'qa-chat', title,
    message: 'QA', streamIdleMs: 0 };
  const limit = require('./chat-context.cjs').hostedLimit({ id: 'qa-provider' });
  assert.deepEqual(limit, { limit: 32768, limitSource: 'Default for hosted providers' });
  const row = native.preparedTurn({ ...turn, providerRow: true, runtimeLimit: limit });
  assert.equal(row.managerEnabled, false);
  assert.equal(row.modelLease, false);
  assert.equal(row.chat.title.enabled, false);
  assert.deepEqual(row.chat.title, { ...title, enabled: false });
  assert.deepEqual(row.runtimeLimit, { tokens: 32768, source: 'Default for hosted providers' });
  const stated = require('./chat-context.cjs').hostedLimit({ id: 'qa-provider', contextTokens: 65536 });
  assert.deepEqual(native.preparedTurn({ ...turn, providerRow: true, runtimeLimit: stated }).runtimeLimit, { tokens: 65536, source: 'Provider setting' });
  // Any other frame is the one the earlier executors read: no runtimeLimit key, the flags and the title as given.
  for (const other of [turn, { ...turn, providerRow: false, runtimeLimit: limit }, { ...turn, providerRow: 'yes', runtimeLimit: limit }]) {
    const f = native.preparedTurn(other);
    assert.equal('runtimeLimit' in f, false);
    assert.equal(f.managerEnabled, true);
    assert.equal(f.modelLease, true);
    assert.equal(f.chat.title, title);
  }
});

test('the sign-in row hands off only to a front naming both tokens, with this server\'s switch on and core\'s egress lock lifted (council p10-1)', () => {
  assert.equal(native.SIGNIN_CAP, 'signin-transport-v1');
  assert.equal(native.SIGNIN_SWITCH, 'NOEVIA_RUST_SIGNIN_TRANSPORT');
  // The sign-in row as chat.cjs describes it: not the default row, external (provider-egress.cjs), the sign-in kind, no key.
  const base = { diary: false, compactOnly: false, providerId: 'qa-signin', defaultProviderId: 'default', machine: false, external: true, chatgpt: true,
    routeTarget: false, authorized: false, attachedImages: 0, retrievedImages: false, messages: [{ role: 'user', content: 'x' }], provenance: false,
    framingReasoner: false, narrowed: false, gate: false, supervision: false, injected: false, pageSave: false };
  const all = { ...base, providers: true, signin: true, signinSwitch: true };
  assert.equal(native.signinRowFacts(all), true);
  assert.equal(native.plainProviderRow(all), false, 'not a plain row');
  // Core's own lock: the execute bridge does not run provider-egress.cjs's per-call rules yet, so the row stays here.
  assert.equal(native.SIGNIN_EGRESS_AT_BRIDGE, false);
  assert.equal(native.signinRow(all), false);
  assert.equal(native.frontRow(all), false);
  assert.equal(native.refusal(all), 'provider');
  assert.equal(native.refusal({ ...all, authorized: true }), 'provider');
  // Each of the three is needed, and only `true` counts.
  for (const drop of ['providers', 'signin', 'signinSwitch']) {
    for (const v of [false, undefined, 'yes', 1]) {
      const t = { ...all, [drop]: v };
      assert.equal(native.signinRowFacts(t), false, `${drop}=${v}`);
      assert.equal(native.refusal(t), 'provider', `${drop}=${v}`);
    }
  }
  // As before without them (the row stays here), whatever the front names.
  assert.equal(native.refusal(base), 'provider');
  assert.equal(native.refusal({ ...base, providers: true }), 'provider', 'providers alone keeps the sign-in row here');
  assert.equal(native.refusal({ ...base, signin: true, signinSwitch: true }), 'provider', 'the sign-in token alone lifts nothing');
  // Only the sign-in kind: an external row that is not it, a machine, a route target or the default row stays here.
  for (const change of [{ chatgpt: false }, { machine: true }, { routeTarget: true }, { providerId: 'default' }]) {
    assert.equal(native.signinRowFacts({ ...all, ...change }), false, JSON.stringify(change));
  }
  assert.equal(native.refusal({ ...all, chatgpt: false }), 'provider', 'an external keyed row stays here');
  assert.equal(native.refusal({ ...all, machine: true }), 'provider');
  assert.equal(native.refusal({ ...all, routeTarget: true }), 'provider');
  assert.equal(native.signinRowFacts(null), false);
  assert.deepEqual(native.refusals({ ...base, authorized: true }), ['provider', 'provider-key']);
  // Every other reason still keeps the turn here (while the lock holds, after the row's own `provider`).
  assert.equal(native.refusal({ ...all, diary: true }), 'diary');
  assert.deepEqual(native.refusals({ ...all, provenance: true }).filter((r) => r === 'provider' || r === 'provenance'), ['provider', 'provenance']);

  // The frame carries the front row's facts, as for a plain provider row (chat.cjs passes frontRow as providerRow;
  // once the lock is lifted it is signinRowFacts' answer).
  const title = { chatId: 'qa-chat', listId: null, firstMessage: 'QA', firstReply: '', enabled: true };
  const turn = { startedAt: 1, model: 'qa-model', effort: 'default', providerId: 'qa-signin', providerLabel: 'QA sign-in',
    upstreamUrl: 'https://qa-signin.example/v1/chat/completions', limitScope: 'qa', messages: [], tools: [], routes: [], writes: [], public: [],
    automaticOnlyWrites: [], managerEnabled: true, modelLease: true, chatId: 'qa-chat', contextId: 'qa-chat', chatKey: 'qa-chat', title,
    message: 'QA', streamIdleMs: 0 };
  const limit = require('./chat-context.cjs').hostedLimit({ id: 'qa-signin', kind: 'chatgpt-oauth' });
  const f = native.preparedTurn({ ...turn, providerRow: native.signinRowFacts(all), runtimeLimit: limit });
  assert.equal(f.managerEnabled, false);
  assert.equal(f.modelLease, false);
  assert.equal(f.chat.title.enabled, false);
  assert.deepEqual(f.runtimeLimit, { tokens: limit.limit, source: limit.limitSource });
  assert.equal(f.upstreamUrl, turn.upstreamUrl);
});

test('refusals lists every reason in refusal\'s order; refusal is its first', () => {
  const base = { providerId: 'default', defaultProviderId: 'default', messages: [{ role: 'user', content: 'x' }] };
  assert.deepEqual(native.refusals(base), []);
  const all = { ...base, provenance: true, narrowed: true, supervision: true, skills: true };
  assert.deepEqual(native.refusals(all), ['skills', 'provenance', 'narrowed-tools', 'step-supervision']);
  assert.equal(native.refusal(all), 'skills');
  // A check that throws (no messages list) is left out of the log's list; refusal() still answers as before.
  assert.deepEqual(native.refusals({ providerId: 'default', defaultProviderId: 'default', chatIdNotText: true }), ['chat-id']);
  assert.equal(native.refusal({ chatIdNotText: true }), 'chat-id');
});

test('a Diary extras turn hands off only to a front naming diary, unsupervised and untitled; a journaled preparation stays (R16)', async (t) => {
  const diary = { project: { id: require('./diary-extras.cjs').PROJECT_ID, name: 'QA Diary extras' },
    body: { spaceId: 'diary-extras', extrasEnabled: true, sessionId: 'qa-session-1' },
    deps: { authService: { audit() {}, diaryEnabled: () => true }, chatTitles: { save() {} } } };
  const all = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner'];
  const turn = async (options) => {
    const logged = [];
    const log = console.log;
    console.log = (line) => logged.push(String(line));
    try { return { ...(await runTurn(t, { requested: true, frames: answer, ...diary, ...options })), logged }; } finally { console.log = log; }
  };
  const kept = await turn({ caps: all });
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.ok(kept.logged.includes('[chat] native executor not used for this turn: diary'));
  // Exactly as without the request.
  const unasked = await runTurn(t, { frames: answer, ...diary });
  assert.deepEqual(stable(kept.events), stable(unasked.events));
  assert.equal(kept.requests.length, 1);
  // With `diary` (and step supervision on): handed off, with Node's Diary differences in the frame.
  const handed = await turn({ caps: [...all, 'diary'], supervising: true });
  const frame = handed.events.at(-1);
  assert.equal(frame.type, 'prepared');
  assert.equal(handed.requests.length, 0);
  assert.equal(frame.chat.id, 'diary-extra-qa-session-1');
  assert.equal('supervise' in frame, false, 'a Diary space is never supervised');
  assert.equal(frame.chat.title.enabled, false, 'a Diary turn gets no title');
  assert.equal(frame.turn.declineEndsReply, false);
  assert.equal(frame.turn.record, false);
  // An ordinary turn of the same front keeps its title and supervision.
  const plain = await runTurn(t, { requested: true, caps: all, supervising: true, frames: answer, deps: { chatTitles: { save() {} } } });
  assert.equal(plain.events.at(-1).chat.title.enabled, true);
  assert.equal(plain.events.at(-1).supervise, true);
  // The Diary extras project outside a Diary space: handed off with its record and supervision, without a title.
  const project = await turn({ caps: [...all, 'diary'], supervising: true, body: {} });
  const projectFrame = project.events.at(-1);
  assert.equal(projectFrame.type, 'prepared');
  assert.equal(projectFrame.supervise, true);
  assert.equal(projectFrame.chat.title.enabled, false);
  assert.equal(projectFrame.turn.record, true);
  assert.equal(projectFrame.turn.declineEndsReply, true);
  // A preparation the client can recover (recoveryId) journals every event (diary-jobs.cjs): it stays here.
  const journaled = await turn({ caps: [...all, 'diary'], body: { ...diary.body, recoveryId: 'qa-preparation-0001', entryDay: '2026-11-14' } });
  assert.notEqual(journaled.events.at(-1).type, 'prepared');
  assert.ok(journaled.logged.includes('[chat] native executor not used for this turn: diary-recovery'), journaled.logged.join('|'));
});

test('a recoverable Diary extras preparation hands off to a front naming diary-journal, whose op feeds and finishes its journal (R16)', async (t) => {
  const caps = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner', 'diary', 'diary-journal'];
  let dir = null;
  const handed = await runTurn(t, { requested: true, caps, frames: answer, before: (d) => { dir = d; },
    project: { id: require('./diary-extras.cjs').PROJECT_ID, name: 'QA Diary extras' },
    body: { spaceId: 'diary-extras', extrasEnabled: true, sessionId: 'qa-session-2', recoveryId: 'qa-preparation-0002', entryDay: '2026-11-14' },
    deps: { authService: { audit() {}, diaryEnabled: () => true } } });
  const frame = handed.events.at(-1);
  assert.equal(frame.type, 'prepared');
  assert.equal(handed.requests.length, 0);
  const handle = frame.turn.diaryJournal;
  assert.match(handle, /^[0-9a-f]{32}$/);
  const record = () => JSON.parse(fs.readFileSync(path.join(dir, 'diary-conversations', '2026-11-14', 'qa-preparation-0002.json'), 'utf8'));
  const active = () => JSON.parse(fs.readFileSync(path.join(dir, 'diary-conversations', 'active.json'), 'utf8')).files;
  // handleChatTurn did not finish it at the cut: the record still runs, and this process says so.
  assert.equal(record().state, 'running');
  assert.deepEqual(active(), ['2026-11-14/qa-preparation-0002.json']);
  const { call } = bridge();
  const op = `${native.NATIVE_PREFIX}diary-journal`;
  assert.equal((await call(op, { user: 'qa-other', handle, events: [], finish: false })).status, 404, 'another account');
  for (const bad of [{ user: 'qa-user', handle, events: [] }, { user: 'qa-user', handle, events: {}, finish: false },
    { user: 'qa-user', handle, events: ['x'], finish: false }, { user: 'qa-user', events: [], finish: false }, { handle, events: [], finish: false }]) {
    assert.equal((await call(op, bad)).status, 400, JSON.stringify(bad));
  }
  assert.equal((await call(op, { user: 'qa-user', handle, events: [{ type: 'delta', text: 'QA prepared ' }], finish: false })).status, 204);
  assert.equal(record().state, 'running');
  assert.equal((await call(op, { user: 'qa-user', handle, events: [{ type: 'delta', text: 'answer.' }, { type: 'done' }], finish: true })).status, 204);
  assert.deepEqual([record().state, record().content], ['complete', 'QA prepared answer.']);
  assert.deepEqual(active(), []);
  assert.equal((await call(op, { user: 'qa-user', handle, events: [], finish: true })).status, 404, 'finished once');
  assert.equal(require('./rust-chat-journal.cjs').journals.size(), 0);
});

test('a recoverable preparation that stays here after all lets go of its journal, which Node finishes (R16)', async (t) => {
  const journals = require('./rust-chat-journal.cjs').journals;
  const caps = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner', 'diary', 'diary-journal'];
  const diary = { project: { id: require('./diary-extras.cjs').PROJECT_ID, name: 'QA Diary extras' },
    deps: { authService: { audit() {}, diaryEnabled: () => true } } };
  const body = (id, message) => ({ spaceId: 'diary-extras', extrasEnabled: true, sessionId: 'qa-session-3', recoveryId: id, entryDay: '2026-11-14', ...(message ? { message } : {}) });
  const read = (dir, id) => JSON.parse(require('node:fs').readFileSync(path.join(dir, 'diary-conversations', '2026-11-14', `${id}.json`), 'utf8'));
  // A text the executor cannot read (reserved-text): Node runs the turn, feeds the journal and finishes it complete.
  let dir = null;
  const reserved = await runTurn(t, { requested: true, caps, frames: answer, ...diary, before: (d) => { dir = d; }, body: body('qa-preparation-0003', 'QA \udbff\udc00 text') });
  assert.notEqual(reserved.events.at(-1).type, 'prepared');
  assert.equal(read(dir, 'qa-preparation-0003').state, 'complete');
  assert.equal(journals.size(), 0);
  // The client leaves before the cut: no frame goes out, the journal is not handed over and is finished at once.
  let res = null;
  const counts = require('./chat-handoff-counts.cjs').createCounts({ log: () => {} });
  const left = await runTurn(t, { requested: true, caps, frames: answer, ...diary, before: (d) => { dir = d; }, onRes: (r) => { res = r; },
    body: body('qa-preparation-0004'),
    deps: { ...diary.deps, handoffCounts: counts, chatToolRouter: { select: async (ids) => { res.emit('close'); return { ids, routed: false }; } } } });
  assert.equal(left.events.some((e) => e.type === 'prepared'), false);
  assert.deepEqual(counts.snapshot().first, { aborted: 1 }, 'the client-gone check before the cut ended it');
  assert.equal(read(dir, 'qa-preparation-0004').state, 'uncertain');
  assert.equal(journals.size(), 0);
});

test('a turn of a chat deleted while it was prepared hands off only to a front naming deleted (R16)', async (t) => {
  const deleted = { before: (dir) => require('./chat-lists.cjs').addTombstone(dir, 'qa-chat-1') };
  const caps = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner'];
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept, handed;
  try {
    kept = await runTurn(t, { requested: true, caps, frames: answer, ...deleted });
    handed = await runTurn(t, { requested: true, caps: [...caps, 'deleted'], frames: answer, ...deleted });
  } finally { console.log = log; }
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.ok(logged.includes('[chat] native executor not used for this turn: deleted'));
  assert.equal(kept.requests.length, 0, 'the model is asked nothing for a deleted chat (noevia#2977)');
  assert.equal(handed.events.at(-1).type, 'prepared');
  assert.equal(handed.events.at(-1).chat.id, 'qa-chat-1');
  assert.equal(handed.requests.length, 0);
});

test('every turn reaching the cut is counted by what kept it from the native executor, names and counts only (R16, R8 D19)', async (t) => {
  const lines = [];
  const counts = require('./chat-handoff-counts.cjs').createCounts({ log: (line) => lines.push(line) });
  const handed = await runTurn(t, { requested: true, frames: answer, deps: { handoffCounts: counts } });
  assert.equal(handed.events.at(-1).type, 'prepared');
  await runTurn(t, { requested: true, supervising: true, frames: answer, deps: { handoffCounts: counts } });
  await runTurn(t, { frames: answer, deps: { handoffCounts: counts } });
  assert.deepEqual(counts.snapshot(), { turns: 3, first: { native: 1, 'step-supervision': 1, 'not-requested': 1 }, any: { 'step-supervision': 1 } });
  // The first counted turn logs a line; the next ones wait for the 25th turn or the hour.
  assert.deepEqual(lines, ['[chat] native hand-off counts after 1 turns: first native=1; any none']);
});

test('a provenance policy turn hands off only to a front naming provenance, and its frame says so (#769, R15)', async (t) => {
  const on = { provenancePolicy: { enabled: () => true } };
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept, both;
  try {
    kept = await runTurn(t, { requested: true, caps: ['skills', 'once'], frames: answer, deps: on });
    both = await runTurn(t, { requested: true, caps: ['skills', 'once'], supervising: true, frames: answer, deps: on });
  } finally { console.log = log; }
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.equal(kept.requests.length, 1, 'Node ran the turn');
  assert.ok(logged.includes('[chat] native executor not used for this turn: provenance'));
  // What else would keep it here is logged on its own line (names only); nothing else for a plain turn.
  assert.equal(logged.filter((l) => l.startsWith('[chat] native executor would also need:')).length, 1);
  assert.ok(logged.includes('[chat] native executor would also need: step-supervision'));
  assert.equal(both.requests.length, 1);
  const handed = await runTurn(t, { requested: true, caps: ['skills', 'once', 'provenance'], frames: answer, deps: on });
  assert.equal(handed.events.at(-1).type, 'prepared');
  assert.equal(handed.events.at(-1).provenance, true);
  assert.equal(handed.requests.length, 0, 'the front runs the rounds');
  // A flag read that throws counts as on (as chat.cjs's own taint store reads it).
  const threw = await runTurn(t, { requested: true, caps: ['provenance'], frames: answer, deps: { provenancePolicy: { enabled: () => { throw new Error('QA flag'); } } } });
  assert.equal(threw.events.at(-1).provenance, true);
  // Off (or no policy): no key, so the frame is the one earlier executors read; the capability alone changes nothing.
  for (const deps of [{}, { provenancePolicy: { enabled: () => false } }]) {
    const off = await runTurn(t, { requested: true, caps: ['provenance'], frames: answer, deps });
    assert.equal(off.events.at(-1).type, 'prepared');
    assert.equal('provenance' in off.events.at(-1), false);
  }
  // Still in Node with a step supervisor even for a front naming provenance (the next reason, R15's table).
  const supervised = await runTurn(t, { requested: true, caps: ['provenance'], supervising: true, frames: answer, deps: on });
  assert.equal(supervised.requests.length, 1);
});

test('a turn whose routed tools were narrowed hands off only to a front naming more-tools, with what more_tools widens to (R15)', async (t) => {
  // The router keeps the first selected box only (chat-tool-routing.cjs answers narrowed when it drops some).
  const narrow = { chatToolRouter: { select: async (ids) => ({ ids: ids.slice(0, 1), routed: true, narrowed: ids.length > 1 }) } };
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept;
  try { kept = await runTurn(t, { requested: true, caps: ['skills', 'once', 'provenance'], frames: answer, deps: narrow }); } finally { console.log = log; }
  assert.equal(kept.requests.length, 1, 'Node ran the turn');
  assert.ok(logged.includes('[chat] native executor not used for this turn: narrowed-tools'));
  assert.ok(kept.requests[0].tools.some((tool) => tool.function.name === 'more_tools'));
  const handed = await runTurn(t, { requested: true, caps: ['more-tools'], frames: answer, deps: narrow });
  const frame = handed.events.at(-1);
  assert.equal(frame.type, 'prepared');
  const offered = frame.tools.map((tool) => tool.function.name);
  assert.ok(offered.includes('more_tools'), 'the narrowed list carries more_tools');
  assert.ok(!offered.some((n) => n.startsWith('drive_')), 'the Drive box was routed away');
  const widened = frame.widen.tools.map((tool) => tool.function.name);
  assert.ok(widened.includes('drive_read_file') && widened.includes('drive_create_file') && !widened.includes('more_tools'));
  assert.deepEqual(frame.widen.writes, widened.filter((n) => ['drive_create_file', 'drive_update_file', 'drive_trash_file'].includes(n)));
  assert.deepEqual(Object.keys(frame.widen), ['tools', 'routes', 'writes', 'public', 'editTools', 'onceTools', 'asked']);
  // Every name the resolution read the policy for, in order, with its write class and answer (none blocked here).
  assert.deepEqual(frame.widen.asked.map(([n]) => n), widened);
  assert.ok(frame.widen.asked.every(([n, write, blocked]) => write === frame.widen.writes.includes(n) && blocked === false));
  assert.deepEqual(frame.widen.routes, []);
  // A tool only the widened list offers counts for the checks on what the turn may offer (here the stream guard's).
  const egress = require('./provider-egress.cjs');
  egress.__setStreamGuardEnabledForTests(true);
  egress.setToolArgumentSchema('drive_read_file', { type: 'object' });
  const guardLog = [];
  console.log = (line) => guardLog.push(String(line));
  let guarded;
  try { guarded = await runTurn(t, { requested: true, caps: ['more-tools'], frames: answer, deps: narrow }); }
  finally { console.log = log; egress.setToolArgumentSchema('drive_read_file', null); egress.__setStreamGuardEnabledForTests(false); }
  assert.equal(guarded.requests.length, 1, 'Node ran the turn');
  assert.ok(guardLog.includes('[chat] native executor not used for this turn: stream-guard'));
  // A resolution of the widened list that throws keeps the turn here; the other reasons are still logged.
  // (The preparation resolves the routed list once; the widened list is the next resolution.)
  let resolutions = 0;
  const failing = { ...narrow, wrapResolve: (real) => (...a) => { resolutions += 1; if (resolutions === 2) throw new Error('QA resolve'); return real(...a); } };
  const failLog = [];
  console.log = (line) => failLog.push(String(line));
  let failed;
  try { failed = await runTurn(t, { requested: true, caps: ['more-tools'], frames: answer, deps: failing }); } finally { console.log = log; }
  assert.equal(resolutions >= 2, true);
  assert.equal(failed.requests.length, 1, 'Node ran the turn');
  assert.ok(failLog.includes('[chat] native executor not used for this turn: refusal-input'), failLog.join('|'));
  resolutions = 0;
  const failBoth = [];
  console.log = (line) => failBoth.push(String(line));
  try { await runTurn(t, { requested: true, caps: ['more-tools'], supervising: true, frames: answer, deps: failing }); } finally { console.log = log; }
  assert.ok(failBoth.includes('[chat] native executor not used for this turn: step-supervision'), failBoth.join('|'));
  // Not narrowed (or the router off): no `widen` key, the frame earlier executors read.
  const plain = await runTurn(t, { requested: true, caps: ['more-tools'], frames: answer });
  assert.equal(plain.events.at(-1).type, 'prepared');
  assert.equal('widen' in plain.events.at(-1), false);
});

test('step supervision: a supervised turn hands off only to a front naming supervise; the supervise op answers the supervisor (R15)', async (t) => {
  const kept = await runTurn(t, { requested: true, caps: ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images'], supervising: true, frames: answer });
  assert.equal(kept.requests.length, 1, 'Node ran the turn');
  const handed = await runTurn(t, { requested: true, caps: ['supervise'], supervising: true, frames: answer });
  assert.equal(handed.events.at(-1).type, 'prepared');
  assert.equal(handed.events.at(-1).supervise, true);
  const off = await runTurn(t, { requested: true, caps: ['supervise'], frames: answer });
  assert.equal('supervise' in off.events.at(-1), false, 'no key while supervision is off');
  // The op: the supervisor sees what chat.cjs's superviseNextStep hands it, and its action comes back.
  const asked = [];
  const supervisor = (answer) => require('./step-supervision.cjs').createStepSupervision({ enabled: () => true, log: () => {},
    provider: { decide: async (input) => { asked.push(input); return answer; } } });
  const p = `${native.NATIVE_PREFIX}supervise`;
  const outputs = [{ role: 'assistant', content: '' }, { role: 'tool', content: 'QA tool result.' }];
  const body = { user: 'qa-user', round: 0, goal: 'QA goal', outputs, wrote: false };
  for (const [answer, action] of [[{ action: 'continue' }, 'continue'], [{ action: 'verify' }, 'verify'],
    [{ action: 'escalate', scores: { continue: 0.1, verify: 0.1, escalate: 0.8 } }, 'escalate'],
    // A weak escalation after a read-only round carries on (#1456); after a write it stops.
    [{ action: 'escalate', scores: { continue: 0.3, verify: 0.2, escalate: 0.5 } }, 'continue']]) {
    const { call } = bridge({ stepSupervision: supervisor(answer) });
    assert.deepEqual((await call(p, body)).body, { action }, JSON.stringify(answer));
  }
  assert.deepEqual(asked[0], { round: 0, goal: 'QA goal', outputs, choices: ['continue', 'verify', 'escalate'] });
  const weak = { action: 'escalate', scores: { continue: 0.3, verify: 0.2, escalate: 0.5 } };
  assert.deepEqual((await bridge({ stepSupervision: supervisor(weak) }).call(p, { ...body, wrote: true })).body, { action: 'escalate' });
  // Without a supervisor (or a round past the checks): continue. Bad input: 400, the supervisor not asked.
  assert.deepEqual((await bridge().call(p, body)).body, { action: 'continue' });
  asked.length = 0;
  const { call } = bridge({ stepSupervision: supervisor({ action: 'verify' }) });
  for (const bad of [{ ...body, round: 4 }, { ...body, goal: 7 }, { ...body, goal: 'g'.repeat(1501) }, { ...body, wrote: 'yes' }, { ...body, outputs: [{ role: 'user', content: 'x' }] },
    { ...body, outputs: Array(9).fill({ role: 'tool', content: 'x' }) }, { ...body, outputs: [{ role: 'tool', content: 'x'.repeat(1501) }] }]) {
    assert.equal((await call(p, bad)).status, 400, JSON.stringify(bad).slice(0, 80));
  }
  assert.equal(asked.length, 0);
});

test('a framed chat with the framing reasoner on hands off unless the tool gate decided (#740, R15)', async (t) => {
  // A confirmed search frame stored on the chat (chat-frame-steering.cjs storedFrame) and the reasoner configured.
  const framed = { chats: [{ id: 'qa-chat-1', frame: { kind: 'search', confirmed: true, projectId: 'qa-project', source: 'user' } }] };
  const condensed = [];
  const reasoner = { chatFramingEnabled: () => true, framingReasoner: { condense: async (input) => { condensed.push(input); return { ok: false }; } } };
  const handed = await runTurn(t, { requested: true, frames: answer, project: framed, deps: reasoner });
  assert.equal(handed.events.at(-1).type, 'prepared', 'no gate decision: nothing of the reasoner runs after the cut');
  assert.equal(condensed.length, 0);
  // With a gate decision the turn stays here (the reasoner condenses the gate's prefetch in Node).
  const gated = { ...reasoner, toolGate: { evaluate: async () => ({ decision: { tool: 'drive_read_file', mode: 'prefetch', args: { fileId: 'qa-file' } } }), record() {} } };
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept;
  try { kept = await runTurn(t, { requested: true, frames: answer, project: framed, deps: gated }); } finally { console.log = log; }
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.ok(logged.includes('[chat] native executor not used for this turn: framing-reasoner'), logged.join('|'));
  assert.ok(logged.includes('[chat] native executor would also need: tool-gate'), logged.join('|'));
  assert.equal(condensed.length, 1, 'Node condensed its own prefetch');
  condensed.length = 0;
  // A front naming `reasoner` and `tool-gate` gets it, with the frame's kind for the condense op (R15).
  const both = await runTurn(t, { requested: true, caps: ['tool-gate', 'reasoner'], frames: answer, project: framed, deps: gated });
  assert.equal(both.events.at(-1).type, 'prepared');
  assert.deepEqual(both.events.at(-1).reasoner, { kind: 'search' });
  assert.equal(condensed.length, 0, 'nothing condensed before the cut');
  // Without a gate decision: no key, even for a front naming `reasoner`.
  const plainHanded = await runTurn(t, { requested: true, caps: ['reasoner'], frames: answer, project: framed, deps: reasoner });
  assert.equal('reasoner' in plainHanded.events.at(-1), false);
});

test('a tool gate decision hands off to a front naming tool-gate with the tool (and a prefetch its arguments) (R15)', async (t) => {
  const gated = (decision) => ({ toolGate: { evaluate: async () => ({ decision }), record() {} } });
  const require1 = gated({ tool: 'drive_read_file', mode: 'require' });
  const kept = await runTurn(t, { requested: true, caps: ['supervise'], frames: answer, deps: require1 });
  // Node ran the turn: the required tool named on the first request, and (the model answering without it) one retry.
  assert.equal(kept.requests.length, 2);
  assert.deepEqual(kept.requests[0].tool_choice, { type: 'function', function: { name: 'drive_read_file' } });
  const handed = await runTurn(t, { requested: true, caps: ['tool-gate'], frames: answer, deps: require1 });
  assert.deepEqual(handed.events.at(-1).gate, { tool: 'drive_read_file' });
  // A write is never forced (chat.cjs): handed off, no gate.
  const write = await runTurn(t, { requested: true, caps: ['tool-gate'], frames: answer, deps: gated({ tool: 'drive_create_file', mode: 'require' }) });
  assert.equal(write.events.at(-1).type, 'prepared');
  assert.equal('gate' in write.events.at(-1), false);
  // No decision: no key.
  const none = await runTurn(t, { requested: true, caps: ['tool-gate'], frames: answer, deps: gated('none') });
  assert.equal('gate' in none.events.at(-1), false);
  // Prefetch: the executor runs the read before the model, with the decision's arguments.
  const prefetch = await runTurn(t, { requested: true, caps: ['tool-gate'], frames: answer, deps: gated({ tool: 'drive_read_file', mode: 'prefetch', args: { fileId: 'qa-file' } }) });
  assert.deepEqual(prefetch.events.at(-1).gate, { tool: 'drive_read_file', prefetch: { fileId: 'qa-file' } });
  assert.equal(prefetch.requests.length, 0);
});

test('frameTooLarge refuses a prepared line longer than the front reads (PREPARED_CAP bytes of UTF-8)', () => {
  assert.equal(native.PREPARED_CAP, 40 * 1024 * 1024);
  assert.equal(native.frameTooLarge('x'.repeat(native.PREPARED_CAP)), false);
  assert.equal(native.frameTooLarge('x'.repeat(native.PREPARED_CAP + 1)), true);
  assert.equal(native.frameTooLarge('é'.repeat(native.PREPARED_CAP / 2) + 'x'), true, 'counted in bytes, not characters');
  assert.equal(native.frameTooLarge(null), true);
});

// The bridges, through a fake loopback request.
function bridge(overrides = {}) {
  const calls = [];
  const handle = native.createToolBridge({
    secret: SECRET, json: (res, status, body) => { res.status = status; res.body = body; },
    readJson: async (req) => req.body, asUser: async (userId, fn) => { calls.push(['asUser', userId]); return fn(); },
    getProject: (id) => (id === 'qa-project' ? { id } : null),
    executeToolCall: async (project, name, args, allowed, signal, outcome, options) => {
      calls.push(['execute', project?.id || null, name, args, [...allowed], options.chatKey, options.exchangeKey, [...options.routes]]);
      if (name === 'qa_fails') outcome.failed = true;
      return `QA ${name} result`;
    },
    writeTargetFor: async (name, args, { user, chatKey }) => { calls.push(['target', name, args, user, chatKey]); return name === 'qa_write' ? { target: 'QA file', kind: 'drive' } : null; },
    recordToolUse: (ws, name) => calls.push(['recordToolUse', ws, name]), currentWorkspace: () => 'qa-ws', currentUser: () => ({ id: 'qa-user' }),
    recordUsage: (ws, model, reported) => calls.push(['recordUsage', ws, model, reported]), recordSample: (...a) => calls.push(['recordSample', ...a]),
    // No call here is a write unless a test says so (noevia-rs#566: a write in a fenced chat needs that chat's fence).
    isWriteTool: () => false,
    // Its own table of handed-off egress turns (noevia-core#443) unless a test names the process's own.
    egressTurns: typeof native.createEgressTurns === 'function' ? native.createEgressTurns() : undefined,
    ...overrides,
  });
  const call = async (url, body, { trusted = true, method = 'POST', onRes = null } = {}) => {
    const req = new EventEmitter();
    Object.assign(req, { url, method, body, socket: { remoteAddress: trusted ? '127.0.0.1' : '10.0.0.9' }, headers: { 'x-noevia-store-token': SECRET } });
    const res = new EventEmitter();
    res.end = () => {};
    onRes?.(res);
    const handled = await handle(req, res);
    return { handled, status: res.status ?? res.statusCode, body: res.body };
  };
  return { call, calls };
}

test('the busy bridge counts what the asking turn holds; a bad count is one', async () => {
  const seen = [];
  const { call } = bridge({ modelManager: { enabled: true, inferenceBusy: (n) => { seen.push(n); return n < 2; } } });
  const p = `${native.NATIVE_PREFIX}busy`;
  assert.deepEqual((await call(p, { user: 'qa-user', own: 2 })).body, { busy: false });
  for (const own of [0, 9, 1.5, '2', null]) assert.deepEqual((await call(p, { user: 'qa-user', own })).body, { busy: true });
  assert.deepEqual(seen, [2, 1, 1, 1, 1, 1]);
});

test('the abort bridge aborts the running calls of an exchange, which still answer', async () => {
  const started = [];
  const { call } = bridge({
    executeToolCall: async (project, name, args, allowed, signal) => {
      started.push(name);
      await new Promise((resolve) => (signal.aborted ? resolve() : signal.addEventListener('abort', resolve, { once: true })));
      return `QA ${name} stopped`;
    },
  });
  const body = { user: 'qa-user', projectId: 'qa-project', name: 'drive_read_file', args: '{}', allowed: ['drive_read_file'], routes: [], chatKey: 'qa-chat-1', exchangeKey: 'qa-x' };
  const running = call(native.EXECUTE_PATH, body);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, ['drive_read_file']);
  // Another user's or another exchange's abort reaches nothing.
  assert.equal((await call(native.ABORT_PATH, { user: 'qa-other', exchangeKey: 'qa-x' })).status, 204);
  assert.equal((await call(native.ABORT_PATH, { user: 'qa-user', exchangeKey: 'qa-y' })).status, 204);
  let done = false;
  running.then(() => { done = true; });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(done, false);
  assert.equal((await call(native.ABORT_PATH, { user: 'qa-user', exchangeKey: 'qa-x' })).status, 204);
  assert.deepEqual((await running).body, { text: 'QA drive_read_file stopped', failed: false });
  assert.equal((await call(native.ABORT_PATH, { user: 'qa-user' })).status, 400);
  assert.equal((await call(native.ABORT_PATH, { user: 'qa-user', exchangeKey: 'qa-x' }, { trusted: false })).status, 404);
});

test('the execute bridge runs one call as the user and says whether it failed', async () => {
  const { call, calls } = bridge();
  const body = { user: 'qa-user', projectId: 'qa-project', name: 'drive_read_file', args: '{"fileId":"qa"}', allowed: ['drive_read_file'], routes: [['qa_mcp', 'qa-server']], chatKey: 'qa-chat-1', exchangeKey: 'qa-x' };
  assert.deepEqual(await call(native.EXECUTE_PATH, body), { handled: true, status: 200, body: { text: 'QA drive_read_file result', failed: false } });
  assert.deepEqual(calls, [['asUser', 'qa-user'], ['execute', 'qa-project', 'drive_read_file', '{"fileId":"qa"}', ['drive_read_file'], 'qa-chat-1', 'qa-x', [['qa_mcp', 'qa-server']]], ['recordToolUse', 'qa-ws', 'drive_read_file']]);
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...body, name: 'qa_fails' })).body, { text: 'QA qa_fails result', failed: true });
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...body, projectId: null })).status, 200);
  assert.deepEqual(await call(native.EXECUTE_PATH, { ...body, projectId: 'qa-gone' }), { handled: true, status: 404, body: { error: 'no such project' } });
  for (const bad of [{ user: '' }, { name: 3 }, { args: null }, { allowed: 'x' }, { routes: [['a']] }]) assert.equal((await call(native.EXECUTE_PATH, { ...body, ...bad })).status, 400, JSON.stringify(bad));
});

test('the target bridge describes a write, and neither bridge answers anyone but the front', async () => {
  const { call, calls } = bridge();
  const body = { user: 'qa-user', name: 'qa_write', args: '{}', chatKey: 'qa-chat-1' };
  assert.deepEqual((await call(native.TARGET_PATH, body)).body, { target: 'QA file', kind: 'drive' });
  assert.deepEqual(calls.at(-1), ['target', 'qa_write', '{}', { id: 'qa-user' }, 'qa-chat-1']);
  assert.deepEqual((await call(native.TARGET_PATH, { ...body, name: 'qa_read' })).body, {});
  assert.deepEqual(await call(native.TARGET_PATH, body, { trusted: false }), { handled: true, status: 404, body: { error: 'Not found' } });
  assert.equal((await call(native.EXECUTE_PATH, body, { method: 'GET' })).status, 404);
  assert.deepEqual(await call('/internal/chat/other', body), { handled: false, status: undefined, body: undefined });
  const thrown = bridge({ writeTargetFor: async () => { throw Error('QA Drive down'); } });
  assert.deepEqual((await thrown.call(native.TARGET_PATH, body)).body, { error: 'The file this would change could not be looked up' });
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(native.TARGET_PATH, body), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.deepEqual((await gone.call(native.EXECUTE_PATH, { ...body, allowed: [], routes: [] })).status, 404);
  assert.equal((await call(native.TARGET_PATH, { ...body, chatKey: 'x'.repeat(401) })).status, 400);
  assert.equal((await call(native.TARGET_PATH, { ...body, chatKey: 'x'.repeat(400) })).status, 200, 'the chat id cap of the title bridges');
  const failing = bridge({ executeToolCall: async () => { throw Error('QA engine down'); } });
  assert.deepEqual((await failing.call(native.EXECUTE_PATH, { user: 'qa-user', name: 'x', args: '{}', allowed: [], routes: [] })), { handled: true, status: 500, body: { error: 'QA engine down' } });
});

test('the usage and prefill bridges record what a native reply used, in this process', async () => {
  const { call, calls } = bridge();
  const reported = { promptTokens: 40, completionTokens: 4, totalTokens: 44, tokensPerSecond: null };
  assert.deepEqual(await call(native.USAGE_PATH, { user: 'qa-user', model: 'qa-model', reported }), { handled: true, status: 204, body: undefined });
  assert.deepEqual(calls.at(-1), ['recordUsage', 'qa-ws', 'qa-model', reported]);
  for (const bad of [{ reported: { ...reported, promptTokens: -1 } }, { reported: { ...reported, tokensPerSecond: 'x' } }, { model: '' }, { reported: [] }]) {
    assert.equal((await call(native.USAGE_PATH, { user: 'qa-user', model: 'qa-model', reported, ...bad })).status, 400, JSON.stringify(bad));
  }
  assert.deepEqual(await call(native.PREFILL_PATH, { user: 'qa-user', model: 'qa-model', promptTokens: 52, firstTokenMs: 310 }), { handled: true, status: 204, body: undefined });
  assert.deepEqual(calls.at(-2), ['asUser', 'qa-user']);
  assert.deepEqual(calls.at(-1), ['recordSample', 'qa-model', 52, 310]);
  for (const bad of [{ promptTokens: 0 }, { user: undefined }, { model: 'qa\u0000model' }]) {
    assert.equal((await call(native.PREFILL_PATH, { user: 'qa-user', model: 'qa-model', promptTokens: 52, firstTokenMs: 310, ...bad })).status, 400, JSON.stringify(bad));
  }
  assert.equal((await call(native.USAGE_PATH, { user: 'qa-user', model: 'qa\nmodel', reported })).status, 400, 'a control character in model');
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(native.PREFILL_PATH, { user: 'qa-gone', model: 'qa-model', promptTokens: 52, firstTokenMs: 310 }), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.deepEqual(await gone.call(native.USAGE_PATH, { user: 'qa-gone', model: 'qa-model', reported }), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.equal((await call(native.USAGE_PATH, { user: 'qa-user', model: 'qa-model', reported }, { trusted: false })).status, 404);
});

test('the native fact bridges answer through the functions chat.cjs calls, as the user', async () => {
  const seen = [];
  const { call, calls } = bridge({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [{ model_name: 'qa-model', loaded: true }] } }),
      load: async (...a) => { seen.push(['load', ...a]); return { ok: true }; }, inferenceBusy: (n) => { seen.push(['busy', n]); return true; } },
    templateToolsGate: { allowsTools: async (manager, model) => { seen.push(['allows', model]); return model !== 'qa-no-tools'; }, markUnsupported: (model) => seen.push(['unsupported', model]) },
    chatTitles: { autoNamed: (list, chat, first) => { seen.push(['autoNamed', list, chat, first]); return true; }, save: (...a) => seen.push(['save', ...a]) },
  });
  const p = (op) => `${native.NATIVE_PREFIX}${op}`;
  const user = 'qa-user', token = '0123456789abcdef0123456789abcdef';
  assert.deepEqual((await call(p('health'), { user })).body, { ok: true, body: { all_models_loaded: [{ model_name: 'qa-model', loaded: true }] } });
  assert.deepEqual((await call(p('load'), { user, model: 'qa-model', lease: token })).body, { ok: true });
  assert.deepEqual((await call(p('tools-allowed'), { user, model: 'qa-model' })).body, { allowed: true });
  assert.deepEqual((await call(p('tools-allowed'), { user, model: 'qa-no-tools' })).body, { allowed: false });
  assert.equal((await call(p('tools-unsupported'), { user, model: 'qa-model' })).status, 204);
  assert.deepEqual((await call(p('busy'), { user })).body, { busy: true });
  const title = { user, listId: 'qa-project', chatId: 'qa-chat-1', firstMessage: 'QA hello' };
  assert.deepEqual((await call(p('title-auto-named'), title)).body, { autoNamed: true });
  assert.equal((await call(p('title-save'), { ...title, title: 'QA Title' })).status, 204);
  assert.equal(calls.filter(([what, who]) => what === 'asUser' && who === user).length, 8, 'every fact ran as the user');
  // The load runs inside the front's lease (no second lease from the gate), with the caller's abort signal.
  const [, model, options, signal, extra] = seen[0];
  assert.deepEqual([seen[0][0], model, options], ['load', 'qa-model', {}]);
  assert.ok(signal instanceof AbortSignal && !signal.aborted);
  assert.deepEqual(Object.keys(extra), ['lease']);
  assert.deepEqual(extra.lease.headers(), { 'X-Noevia-Lease': token });
  assert.deepEqual(seen.slice(1), [['allows', 'qa-model'], ['allows', 'qa-no-tools'], ['unsupported', 'qa-model'], ['busy', 1],
    ['autoNamed', 'qa-project', 'qa-chat-1', 'QA hello'], ['save', 'qa-project', 'qa-chat-1', 'QA Title', 'QA hello']]);
  // With no gate the front holds no lease (null): chat.cjs's load without one.
  seen.length = 0;
  assert.deepEqual((await call(p('load'), { user, model: 'qa-model', lease: null })).body, { ok: true });
  assert.equal(seen[0].length, 4, 'no lease argument');
  assert.ok(seen[0][3] instanceof AbortSignal);
  const bad = [['load', { user, model: 'qa-model' }], ['load', { user, model: 'qa-model', lease: '' }], ['load', { user, model: 'qa-model', lease: 'a b' }],
    ['load', { user, model: 'qa-model', lease: 'x'.repeat(201) }], ['load', { user, model: 'qa-model', lease: 7 }], ['load', { user, lease: token }],
    ['tools-allowed', { user, model: 'qa\u0000model' }], ['tools-unsupported', { user, model: 'qa\u001fmodel' }], ['load', { user, model: 'qa\u007fmodel', lease: token }],
    ['title-save', title], ['title-auto-named', { ...title, chatId: '' }], ['title-auto-named', { ...title, chatId: 'x'.repeat(401) }]];
  for (const op of ['health', 'load', 'tools-allowed', 'tools-unsupported', 'busy', 'title-auto-named', 'title-save']) bad.push([op, { model: 'qa-model', lease: token, ...title, title: 'QA', user: undefined }]);
  seen.length = 0;
  for (const [op, b] of bad) assert.equal((await call(p(op), b)).status, 400, `${op} ${JSON.stringify(b)}`);
  assert.deepEqual(seen, [], 'nothing ran for a refused request');
  assert.equal((await call(p('title-auto-named'), { ...title, chatId: 'x'.repeat(400), firstMessage: 'x'.repeat(2 * 1024 * 1024) })).status, 200, 'the caps of a chat request');
  assert.equal((await call(p('health'), { user }, { trusted: false })).status, 404);
  assert.deepEqual(await call(`${native.NATIVE_PREFIX}other`, { user }), { handled: false, status: undefined, body: undefined });
});

test('the tool-used bridge counts a call the front answered, as the user (track R13)', async () => {
  const p = `${native.NATIVE_PREFIX}tool-used`;
  const { call, calls } = bridge();
  assert.equal((await call(p, { user: 'qa-user', name: 'read_project_file' })).status, 204);
  assert.deepEqual(calls, [['asUser', 'qa-user'], ['recordToolUse', 'qa-ws', 'read_project_file']]);
  calls.length = 0;
  for (const b of [{ user: 'qa-user' }, { user: 'qa-user', name: '' }, { user: 'qa-user', name: 7 }, { user: 'qa-user', name: 'x'.repeat(201) }, { name: 'read_project_file' }]) {
    assert.equal((await call(p, b)).status, 400, JSON.stringify(b));
  }
  assert.deepEqual(calls.filter(([what]) => what === 'recordToolUse'), [], 'nothing counted for a refused request');
  assert.equal((await call(p, { user: 'qa-user', name: 'read_project_file' }, { trusted: false })).status, 404);
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(p, { user: 'qa-gone', name: 'read_project_file' }), { handled: true, status: 404, body: { error: 'no such account' } });
});

test('the runtime bridge reports this Node\'s versions, as the user (track R5)', async () => {
  const p = `${native.NATIVE_PREFIX}runtime`;
  const { call, calls } = bridge();
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone ?? '';
  assert.deepEqual(await call(p, { user: 'qa-user' }), { handled: true, status: 200, body: { node: process.versions.node, icu: process.versions.icu, tz: process.versions.tz, zone } });
  assert.deepEqual(calls, [['asUser', 'qa-user']]);
  assert.equal((await call(p, {})).status, 400);
  assert.equal((await call(p, { user: 'qa-user' }, { trusted: false })).status, 404);
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(p, { user: 'qa-gone' }), { handled: true, status: 404, body: { error: 'no such account' } });
});

test('a fact bridge refuses a gone account, says when the manager is off, and never sends a failure\'s detail', async () => {
  const p = (op) => `${native.NATIVE_PREFIX}${op}`;
  const user = 'qa-user', token = '0123456789abcdef0123456789abcdef';
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); }, modelManager: { enabled: true, load: async () => ({ ok: true }) } });
  for (const [op, b] of [['health', { user }], ['load', { user, model: 'qa-model', lease: token }], ['tools-allowed', { user, model: 'qa-model' }],
    ['tools-unsupported', { user, model: 'qa-model' }], ['busy', { user }], ['title-auto-named', { user, chatId: 'qa-chat-1', firstMessage: 'QA' }]]) {
    assert.deepEqual(await gone.call(p(op), b), { handled: true, status: 404, body: { error: 'no such account' } }, op);
  }
  const off = bridge({ modelManager: { enabled: false, load: async () => { throw Error('must not load'); } } });
  assert.deepEqual(await off.call(p('health'), { user }), { handled: true, status: 409, body: { enabled: false } });
  assert.deepEqual(await off.call(p('load'), { user, model: 'qa-model', lease: token }), { handled: true, status: 409, body: { enabled: false } });
  const none = bridge({ modelManager: null });
  assert.deepEqual(await none.call(p('load'), { user, model: 'qa-model', lease: null }), { handled: true, status: 409, body: { enabled: false } });
  const logged = [];
  const failing = bridge({ log: (line) => logged.push(line),
    modelManager: { enabled: true, health: async () => { throw Error('fetch failed http://qa-manager.invalid:13305/health'); }, load: async () => { throw Error('QA load detail'); } } });
  assert.deepEqual(await failing.call(p('health'), { user }), { handled: true, status: 500, body: { error: 'the fact could not be read' } });
  assert.deepEqual(await failing.call(p('load'), { user, model: 'qa-model', lease: token }), { handled: true, status: 500, body: { error: 'the fact could not be read' } });
  assert.deepEqual(logged, ['[chat] native health bridge failed: fetch failed http://qa-manager.invalid:13305/health', '[chat] native load bridge failed: QA load detail']);
});

test('the load bridge stops the load when the front goes away', async () => {
  let signal;
  const handle = native.createToolBridge({ secret: SECRET, json: (res, status, body) => { res.status = status; res.body = body; }, readJson: async (req) => req.body,
    asUser: async (_u, fn) => fn(), log() {},
    modelManager: { enabled: true, load: (_m, _o, s) => { signal = s; return new Promise((_resolve, reject) => s.addEventListener('abort', () => reject(s.reason), { once: true })); } } });
  const req = new EventEmitter();
  Object.assign(req, { url: `${native.NATIVE_PREFIX}load`, method: 'POST', body: { user: 'qa-user', model: 'qa-model', lease: null }, socket: { remoteAddress: '127.0.0.1' }, headers: { 'x-noevia-store-token': SECRET } });
  const res = new EventEmitter();
  res.end = () => {};
  const done = handle(req, res);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(signal.aborted, false);
  res.emit('close');
  await done;
  assert.equal(signal.aborted, true);
});

test('chatNativeAsUser (createAsUser) refuses a missing, disabled or removed account and runs a standing one', async (t) => {
  const { AsyncLocalStorage } = require('node:async_hooks');
  const { createWorkspaceStore } = require('./workspace.cjs');
  const { createStubStore } = require('../tests/server/project-store-stub.cjs');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-native-asuser-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const QA = '11111111-2222-4333-8444-000000000001', DISABLED = '11111111-2222-4333-8444-000000000002', REMOVED = '11111111-2222-4333-8444-000000000003';
  // The users table as index.cjs reads it, and the rows the workspace store believes in (the front removed REMOVED's).
  const rows = new Map([[QA, { id: QA, disabled_at: null }], [DISABLED, { id: DISABLED, disabled_at: '2026-11-01T00:00:00Z' }], [REMOVED, { id: REMOVED, disabled_at: null }]]);
  const live = new Set([QA, DISABLED]);
  const workspaceStore = createWorkspaceStore(root, { id: 'local', label: 'Local', baseUrl: '', apiKey: '' }, null, { projectStore: createStubStore(root), userExists: (id) => live.has(id) });
  const scope = new AsyncLocalStorage();
  // index.cjs diaryAsUser and currentWorkspace, over the real workspace store.
  const runAs = (userId, fn) => scope.run({ workspace: workspaceStore.get(userId) }, fn);
  const currentWorkspace = () => { const ws = scope.getStore()?.workspace; if (!ws) throw Error('authenticated workspace context required'); return ws; };
  const asUser = native.createAsUser({ userRow: (id) => rows.get(id), runAs, currentWorkspace });
  assert.equal(await asUser(QA, async () => currentWorkspace().userId), QA);
  const refused = (e) => e.status === 404 && e.message === 'no such account';
  for (const who of ['qa-nobody', DISABLED, REMOVED]) await assert.rejects(async () => asUser(who, async () => 'ran'), refused, who);
  assert.throws(() => workspaceStore.get(REMOVED), (e) => e.status === 410, 'the store\'s own answer is 410');
  // A workspace revoked while held.
  const revoked = native.createAsUser({ userRow: (id) => rows.get(id), runAs: (_id, fn) => scope.run({ workspace: { revoked: true } }, fn), currentWorkspace });
  await assert.rejects(async () => revoked(QA, async () => 'ran'), refused);
  // A 410 from the call itself (a tool's own answer) is not the account's.
  await assert.rejects(async () => asUser(QA, async () => { throw Object.assign(Error('QA upstream gone'), { status: 410 }); }), (e) => e.status === 410 && e.message === 'QA upstream gone');
  // Through the bridge: the refusal is the 404, not a 500.
  const { call } = bridge({ asUser, recordSample() {} });
  assert.deepEqual(await call(native.PREFILL_PATH, { user: REMOVED, model: 'qa-model', promptTokens: 52, firstTokenMs: 310 }), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.equal((await call(native.PREFILL_PATH, { user: QA, model: 'qa-model', promptTokens: 52, firstTokenMs: 310 })).status, 204);
});

// A Project documents box as MCP discovery offers it (noevia's own server): the two edit tools and a read.
const DOCS_TOOL = (name) => ({ type: 'function', function: { name, description: `QA ${name}`, parameters: { type: 'object', properties: { name: { type: 'string' } }, required: ['name'] } } });
const DOCS_BOX = { id: 'qa-docs', label: 'QA documents', source: 'mcp', server: 'qa-internal',
  tools: ['project_read_file', 'project_append_file', 'project_replace_text'].map(DOCS_TOOL), reads: ['project_read_file'] };
const docsBoxes = { mcpBoxes: () => [DOCS_BOX], mcpTools: () => new Map(DOCS_BOX.tools.map((t) => [t.function.name, { readOnly: t.function.name === 'project_read_file', serverId: 'qa-internal' }])) };

test('a turn offering the project edit tools hands off and names them; one offering the coworker page save hands off only to a front naming once', async (t) => {
  const handed = await runTurn(t, { requested: true, frames: answer, project: { toolboxes: ['core', 'qa-docs'] }, boxes: docsBoxes });
  const last = handed.events.at(-1);
  assert.equal(last.type, 'prepared', 'the edit tools no longer keep the turn in Node');
  assert.deepEqual(last.editTools, ['project_append_file', 'project_replace_text']);
  assert.ok(last.writes.includes('project_append_file') && last.writes.includes('project_replace_text') && !last.writes.includes('project_read_file'));
  assert.deepEqual(last.routes.filter(([n]) => n.startsWith('project_')).map(([, s]) => s), ['qa-internal', 'qa-internal', 'qa-internal']);
  // As chat.cjs decides (index.cjs wires projectEditTool to noevia's own server): a name it does not count is not listed.
  const narrowed = await runTurn(t, { requested: true, frames: answer, project: { toolboxes: ['core', 'qa-docs'] }, boxes: docsBoxes, deps: { projectEditTool: (n) => n === 'project_replace_text' } });
  assert.deepEqual(narrowed.events.at(-1).editTools, ['project_replace_text']);
  const plain = await runTurn(t, { requested: true, frames: answer });
  assert.deepEqual(plain.events.at(-1).editTools, []);
  // The coworker page save: still Node's.
  const pageSave = require('./specialist-page-save.cjs').createPageSave({ store: { specialistPageSave: async () => ({ status: 500 }) } });
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept;
  try { kept = await runTurn(t, { requested: true, frames: answer, project: { id: 'specialist-qa' }, boxes: { specialistTools: pageSave } }); } finally { console.log = log; }
  assert.notEqual(kept.events.at(-1).type, 'prepared');
  assert.equal(kept.requests.length, 1, 'Node ran the turn');
  assert.ok(kept.requests[0].tools.some((tool) => tool.function.name === 'space_page_save'));
  assert.ok(logged.includes('[chat] native executor not used for this turn: page-save'));
  // A front that runs the page save's card (#2446: asked every time, `once`) gets the turn, the tool named in onceTools.
  const once = await runTurn(t, { requested: true, caps: ['once'], frames: answer, project: { id: 'specialist-qa' }, boxes: { specialistTools: pageSave } });
  const frame = once.events.at(-1);
  assert.equal(frame.type, 'prepared');
  assert.deepEqual(frame.onceTools, ['space_page_save']);
  assert.ok(frame.writes.includes('space_page_save'), 'the page save is always a write');
  assert.equal('onceTools' in plain.events.at(-1), false, 'a frame without such tools has no onceTools');
});

test('the edit-target bridge resolves a project edit as the user, with its storage account and the digest the call is pinned to', async () => {
  const edits = require('./project-edit-target.cjs');
  const project = { id: 'qa-project', reservedFolder: 'QA Folder', files: [{ name: 'qa-notes.txt', content: 'QA notes' }, { name: 'qa-doc.pdf', content: 'x', document: { state: 'ready' } }] };
  const accounts = [];
  const { call, calls } = bridge({ getProject: (id) => (id === 'qa-project' ? project : null), editStorageAccount: (who) => { accounts.push(who); return null; } });
  const body = { user: 'qa-user', projectId: 'qa-project', name: 'project_append_file', args: '{"name":"qa-notes.txt","text":"QA more"}' };
  assert.deepEqual(await call(native.EDIT_TARGET_PATH, body), { handled: true, status: 200, body: { path: 'qa-notes.txt', account: null, digest: edits.targetDigest('qa-notes.txt', null) } });
  assert.deepEqual(calls, [['asUser', 'qa-user']]);
  assert.deepEqual(accounts, ['qa-user']);
  // Connected storage: a plain-named file is moved into the project folder, and the move is bound to the account.
  const account = 'a'.repeat(64);
  const connected = bridge({ getProject: () => project, editStorageAccount: () => account });
  assert.deepEqual((await connected.call(native.EDIT_TARGET_PATH, { ...body, name: 'project_replace_text' })).body,
    { path: 'QA Folder/Text/qa-notes.txt', account, digest: edits.targetDigest('QA Folder/Text/qa-notes.txt', account) });
  assert.notEqual(edits.targetDigest('QA Folder/Text/qa-notes.txt', account), edits.targetDigest('QA Folder/Text/qa-notes.txt', null));
  // resolveEditTarget's own refusals, as chat.cjs gets them (it adds the final period and the tool's sentence).
  const answered = async (b) => (await call(native.EDIT_TARGET_PATH, { ...body, ...b })).body;
  assert.deepEqual(await answered({ args: '{"name":"qa-doc.pdf"}' }), { error: '"qa-doc.pdf" is an extracted document, not an editable text file.' });
  assert.deepEqual(await answered({ args: '{"name":"qa-gone.txt"}' }), edits.resolveEditTarget(project, '{"name":"qa-gone.txt"}'));
  assert.deepEqual(await answered({ args: 'not json' }), { error: 'the tool arguments were not valid JSON.' });
  assert.deepEqual(await answered({ args: '[]' }), { error: 'the tool arguments must be a JSON object.' });
  // No project, or one that is gone: chat.cjs's getProject answers nothing either.
  for (const b of [{ projectId: null }, { projectId: undefined }, { projectId: 'qa-gone' }]) {
    assert.deepEqual(await answered(b), { error: 'this chat is not in a project, so there are no project files to edit.' }, JSON.stringify(b));
  }
  // A project that cannot be read: refused as a target lookup that throws; the detail is logged, never sent.
  const logged = [];
  const failing = bridge({ log: (line) => logged.push(line), getProject: () => { throw Error('QA store down'); } });
  assert.deepEqual((await failing.call(native.EDIT_TARGET_PATH, body)).body, { error: 'The file this would change could not be looked up' });
  assert.deepEqual(logged, ['[chat] native edit-target bridge failed: QA store down']);
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(native.EDIT_TARGET_PATH, body), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.deepEqual(await call(native.EDIT_TARGET_PATH, body, { trusted: false }), { handled: true, status: 404, body: { error: 'Not found' } });
  assert.equal((await call(native.EDIT_TARGET_PATH, body, { method: 'GET' })).status, 404);
  const before = calls.length;
  for (const bad of [{ name: 'drive_trash_file' }, { name: 'space_page_save' }, { projectId: '' }, { projectId: 7 }, { user: '' }, { args: null }, { projectId: 'x'.repeat(201) }]) {
    assert.equal((await call(native.EDIT_TARGET_PATH, { ...body, ...bad })).status, 400, JSON.stringify(bad));
  }
  assert.equal(calls.length, before, 'nothing ran for a refused request');
});

test('the execute bridge passes an approved edit\'s pinned file in the call\'s options, as chat.cjs does', async () => {
  const seen = [];
  const { call } = bridge({ executeToolCall: async (_p, name, _a, _al, _s, _o, options) => { seen.push(Object.keys(options).includes('editTarget') ? options.editTarget : 'none'); return `QA ${name}`; } });
  const digest = require('./project-edit-target.cjs').targetDigest('qa-notes.txt', null);
  const body = { user: 'qa-user', projectId: 'qa-project', name: 'project_append_file', args: '{}', allowed: ['project_append_file'], routes: [], chatKey: 'qa-chat-1', exchangeKey: 'qa-x' };
  assert.equal((await call(native.EXECUTE_PATH, { ...body, editTarget: digest })).status, 200);
  assert.equal((await call(native.EXECUTE_PATH, body)).status, 200);
  assert.equal((await call(native.EXECUTE_PATH, { ...body, editTarget: null })).status, 200);
  assert.deepEqual(seen, [digest, 'none', 'none'], 'no key at all without one');
  for (const bad of ['qa-notes.txt', digest.toUpperCase(), digest.slice(1), 7, '']) assert.equal((await call(native.EXECUTE_PATH, { ...body, editTarget: bad })).status, 400, String(bad));
  assert.equal(seen.length, 3);
});

// noevia#4159: the front's word that a turn is in the Diary reaches the executor, so a remote tool is refused even on a
// chat id that does not look like a Diary one (a project that happens to be named "diary-x", an API caller's chat).
test('the execute bridge hands the front\'s Diary flag to the executor, which then refuses a remote tool on an ordinary chat id', async () => {
  const dir = require('node:fs').mkdtempSync(require('node:path').join(require('node:os').tmpdir(), 'noevia-diary-bridge-'));
  const dscope = require('./diary-scope.cjs');
  const sent = [];
  const boxes = createToolboxes({ workspace: () => ({ dir }), mcpTools: () => new Map([['qa_remote_search', { tool: {}, readOnly: true, serverId: 'qa-remote' }]]),
    serverRemote: (id) => dscope.remoteServer(id === 'qa-remote' ? { id, auth: 'bearer:QA' } : undefined),
    executeMcp: async (name) => { sent.push(name); return 'QA sent'; } });
  const seen = [];
  const { call } = bridge({ executeToolCall: async (p, name, a, al, s, o, options) => { seen.push(options.diaryScope === true ? 'diary' : Object.keys(options).includes('diaryScope') ? 'odd' : 'none'); return boxes.executeToolCall(p, name, a, al, s, o, options); } });
  try {
    const body = { user: 'qa-user', projectId: 'qa-project', name: 'qa_remote_search', args: '{}', allowed: ['qa_remote_search'], routes: [['qa_remote_search', 'qa-remote']], chatKey: 'qa-ordinary-chat', exchangeKey: 'qa-x' };
    let r = await call(native.EXECUTE_PATH, { ...body, diaryScope: true });
    assert.equal(r.status, 200);
    assert.equal(r.body.text, dscope.REMOTE_TOOL_TEXT, 'refused with the fixed text');
    assert.equal(r.body.notRun, true);
    assert.deepEqual(sent, [], 'nothing went off the box');
    // Without the flag (or with anything but the boolean true) the same call runs: the flag is the only thing that closes it.
    for (const flag of [undefined, false, 'true', 1, null]) {
      r = await call(native.EXECUTE_PATH, { ...body, ...(flag === undefined ? {} : { diaryScope: flag }), exchangeKey: `qa-x-${String(flag)}` });
      assert.equal(r.status, 200, String(flag));
      assert.equal(r.body.text, 'QA sent', String(flag));
    }
    assert.deepEqual(seen, ['diary', 'none', 'none', 'none', 'none', 'none'], 'the option is set only for a true flag');
    assert.equal(sent.length, 5);
  } finally { require('node:fs').rmSync(dir, { recursive: true, force: true }); }
});

// Instruction skills (#272, #546): synthetic QA skills, one reviewed and enabled, one enabled beside it.
const skills = require('./instruction-skills.cjs');
const SKILL = 'qa-skill/SKILL.md', OTHER = 'qa-other/SKILL.md';
const skillBody = (name, line) => `---\nname: ${name}\ndescription: A synthetic QA skill.\n---\n${line}\nQA second line of the synthetic skill body.\n`;
const skillFiles = [{ name: SKILL, content: skillBody('QA Skill', 'QA first line that names the synthetic check steps.') },
  { name: OTHER, content: skillBody('QA Other', 'QA other line about a second synthetic procedure.') }];
const H = skills.hash(skillFiles[0].content), H2 = skills.hash(skillFiles[1].content);
const skillProject = (enabled = { [SKILL]: true, [OTHER]: true }) => ({ id: 'qa-project', files: skillFiles,
  instructionSkills: Object.fromEntries(skillFiles.map((f) => [f.name, { enabled: enabled[f.name] === true, reviewedHash: skills.hash(f.content) }])) });

test('a project turn with instruction skills hands off with the loaded and enabled skills; a pinned one is loaded (#571)', async (t) => {
  const project = { files: skillFiles, instructionSkills: skillProject().instructionSkills };
  const pin = `${skills.skillId({ id: 'qa-project' }, SKILL)}@${H}`;
  const handed = await runTurn(t, { requested: true, caps: ['skills'], frames: answer, project, body: { skill: pin } });
  const last = handed.events.at(-1);
  assert.equal(last.type, 'prepared', 'a project with skills no longer stays in Node');
  assert.deepEqual(last.skills, { loaded: [{ file: SKILL, hash: H, name: 'QA Skill' }],
    enabled: [{ file: SKILL, hash: H, name: 'QA Skill' }, { file: OTHER, hash: H2, name: 'QA Other' }], revokedInHistory: [], imageWarning: '', coverageWarning: '' });
  assert.ok(handed.events.some((e) => e.type === 'skills_scope' && e.text === 'QA Skill'), 'the pin is shown before the cut');
  const unpinned = await runTurn(t, { requested: true, caps: ['skills'], frames: answer, project });
  assert.deepEqual(unpinned.events.at(-1).skills.loaded, []);
  // A skill an earlier turn used and that is disabled now is taken out of the history before the cut, and named.
  const off = { ...project, instructionSkills: skillProject({ [OTHER]: true }).instructionSkills };
  const history = [{ role: 'user', content: 'QA earlier' }, { role: 'assistant', content: `QA earlier reply.\nIt followed SHA-256 ${H} closely.` }];
  const scrubbed = (await runTurn(t, { requested: true, caps: ['skills'], frames: answer, project: off, history })).events;
  assert.deepEqual(scrubbed.at(-1).skills.revokedInHistory, ['QA Skill']);
  assert.ok(!JSON.stringify(scrubbed.at(-1).messages).includes(H));
  assert.ok(scrubbed.some((e) => e.type === 'warning' && e.text.startsWith('Earlier replies in this chat used Skill "QA Skill"')));
  // A project with no skills carries empty lists.
  const none = (await runTurn(t, { requested: true, frames: answer })).events.at(-1).skills;
  assert.deepEqual(none, { loaded: [], enabled: [], revokedInHistory: [], imageWarning: '', coverageWarning: '' });
});

test('the skill bridges check, note and scrub a turn\'s skills as the user, against the project as stored now', async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-native-skills-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const ledger = require('./skill-history.cjs').createSkillHistory({ fs, path });
  let stored = skillProject();
  const { call, calls } = bridge({ getProject: (id) => (id === 'qa-project' ? stored : null), currentWorkspace: () => ({ dir, assertActive() {} }), skillLedger: ledger });
  const at = (op) => `${native.SKILLS_PREFIX}${op}`;
  const loaded = [{ file: SKILL, hash: H, name: 'QA Skill' }];
  const base = { user: 'qa-user', projectId: 'qa-project', chatId: 'qa-chat-1' };
  // revoked: what chat.cjs revokedSkills finds, against the project as stored when asked.
  assert.deepEqual(await call(at('revoked'), { ...base, loaded }), { handled: true, status: 200, body: { gone: [] } });
  assert.deepEqual(calls, [['asUser', 'qa-user']]);
  // read: a call naming the skill file loads it, and the version is recorded in the ledger for the chat.
  const candidates = [{ file: SKILL, hash: H, name: 'QA Skill' }, { file: OTHER, hash: H2, name: 'QA Other' }];
  const read = await call(at('read'), { ...base, candidates, args: '{"name":"qa-skill/SKILL.md"}', result: 'QA unrelated text' });
  assert.deepEqual(read.body, { loaded: [{ file: SKILL, hash: H, name: 'QA Skill' }] });
  const entry = JSON.parse(fs.readFileSync(path.join(dir, 'skill-history.json'), 'utf8')).projects['qa-project'];
  assert.deepEqual(entry.map((e) => [e.file, e.hash, e.name, e.chats]), [[SKILL, H, 'QA Skill', ['qa-chat-1']]]);
  assert.ok(entry[0].lines.length > 0, 'recorded with the version\'s text');
  // A result carrying a skill's SHA-256 (the reader's heading) loads it too; one naming none loads nothing.
  assert.deepEqual((await call(at('read'), { ...base, candidates: candidates.slice(1), args: '{}', result: `Loaded instruction skill "QA Other" (SHA-256 ${H2}).` })).body, { loaded: [candidates[1]] });
  assert.deepEqual((await call(at('read'), { ...base, candidates, args: 'not json', result: 'QA nothing' })).body, { loaded: [] });
  // The same decision as chat.cjs noteSkillRead: skill-reads.cjs.
  assert.deepEqual(require('./skill-reads.cjs').matchedReads(stored, candidates, '{"name":"SKILL.md"}', ''), [], 'an ambiguous bare name resolves to nothing');
  // Disabled now: the loaded skill is gone; a project that is gone revokes them all.
  stored = skillProject({ [OTHER]: true });
  assert.deepEqual((await call(at('revoked'), { ...base, loaded })).body, { gone: [{ file: SKILL, name: 'QA Skill' }] });
  assert.deepEqual((await call(at('revoked'), { ...base, projectId: 'qa-gone', loaded })).body, { gone: [{ file: SKILL, name: 'QA Skill' }] });
  // scrub: the revoked version's text out of the round's messages (the ledger knows it from the read above).
  const messages = [null, { role: 'assistant', content: `QA reply.\nIt used SHA-256 ${H} here.` }, { role: 'assistant', content: 'QA unrelated reply.' }];
  const scrub = await call(at('scrub'), { ...base, messages });
  assert.equal(scrub.status, 200);
  assert.deepEqual(scrub.body.removed, ['QA Skill']);
  assert.deepEqual(scrub.body.changed, [[1, 'QA reply.\n[Skill "QA Skill" was disabled or changed, and its instructions were removed]']]);
  stored = skillProject();
  assert.deepEqual((await call(at('scrub'), { ...base, messages })).body, { changed: [], removed: [] }, 'enabled again: nothing to take out');
  assert.deepEqual((await call(at('scrub'), { ...base, projectId: 'qa-gone', messages })).body, { changed: [], removed: [] });
  // Refusals: not the front, not POST, a gone account, bad input; a failure's detail is logged, never sent.
  assert.deepEqual(await call(at('revoked'), { ...base, loaded }, { trusted: false }), { handled: true, status: 404, body: { error: 'Not found' } });
  assert.equal((await call(at('scrub'), { ...base, messages }, { method: 'GET' })).status, 404);
  assert.equal((await call(`${native.SKILLS_PREFIX}other`, base)).handled, false);
  const before = calls.length;
  for (const [op, bad] of [['revoked', { loaded: [{ file: SKILL, hash: 'x', name: 'QA' }] }], ['revoked', { loaded: null }], ['revoked', { projectId: '' }], ['revoked', { user: '' }],
    ['read', { candidates, args: '{}' }], ['read', { candidates: [{ file: '', hash: H, name: 'QA' }], args: '{}', result: '' }], ['read', { chatId: 7, candidates, args: '{}', result: '' }],
    ['scrub', { messages: [{ role: 'assistant', content: null }] }], ['scrub', { messages: 'x' }], ['scrub', { chatId: 'x'.repeat(401), messages }]]) {
    assert.equal((await call(at(op), { ...base, loaded, ...bad })).status, 400, `${op} ${JSON.stringify(bad)}`);
  }
  assert.equal(calls.filter(([c]) => c === 'asUser').length - before, 9, 'every request naming a user runs as that user before its body is read');
  const gone = bridge({ asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } });
  assert.deepEqual(await gone.call(at('read'), { ...base, candidates, args: '{}', result: '' }), { handled: true, status: 404, body: { error: 'no such account' } });
  const logged = [];
  const failing = bridge({ log: (line) => logged.push(line), getProject: () => { throw Error('QA store down'); } });
  assert.deepEqual(await failing.call(at('revoked'), { ...base, loaded }), { handled: true, status: 500, body: { error: 'the skills could not be checked' } });
  assert.deepEqual(logged, ['[chat] native skills revoked bridge failed: QA store down']);
});

test('the capabilities header is read only with the secret, and removed either way', () => {
  const handoff = native.createHandoff({ secret: SECRET, relayed: () => true });
  const ask = (headers) => { const req = { headers }; const ok = handoff.requested(req); return [ok, [...handoff.capabilities(req)], native.CAPS_HEADER in req.headers]; };
  assert.deepEqual(ask({ [native.HANDOFF_HEADER]: SECRET, [native.CAPS_HEADER]: 'skills, qa-later ,' }), [true, ['skills', 'qa-later'], false]);
  assert.deepEqual(ask({ [native.HANDOFF_HEADER]: SECRET }), [true, [], false]);
  // A client's own header without the secret (or with a wrong one) names nothing and does not reach the turn.
  assert.deepEqual(ask({ [native.CAPS_HEADER]: 'skills' }), [false, [], false]);
  assert.deepEqual(ask({ [native.HANDOFF_HEADER]: 'qa-guess', [native.CAPS_HEADER]: 'skills' }), [false, [], false]);
  const direct = native.createHandoff({ secret: SECRET });
  const req = { headers: { [native.HANDOFF_HEADER]: SECRET, [native.CAPS_HEADER]: 'skills' } };
  assert.equal(direct.requested(req), false, 'not relayed by the front');
  assert.deepEqual([...direct.capabilities(req)], []);
  assert.deepEqual([...handoff.capabilities(null)], []);
});

test('a project with instruction skills stays in Node unless the front names the skills capability', async (t) => {
  const project = { files: skillFiles, instructionSkills: skillProject().instructionSkills };
  const logged = [];
  const log = console.log;
  console.log = (line) => logged.push(String(line));
  let kept, enabledOnly;
  try {
    kept = await runTurn(t, { requested: true, frames: answer, project });
    enabledOnly = await runTurn(t, { requested: true, caps: ['qa-other'], frames: answer, project });
  } finally { console.log = log; }
  for (const turn of [kept, enabledOnly]) {
    assert.notEqual(turn.events.at(-1).type, 'prepared');
    assert.equal(turn.requests.length, 1, 'Node ran the turn');
  }
  assert.equal(logged.filter((l) => l === '[chat] native executor not used for this turn: skills').length, 2);
  assert.equal((await runTurn(t, { requested: true, caps: ['skills'], frames: answer, project })).events.at(-1).type, 'prepared');
  // Through the real hand-off: the header from the front, with the secret.
  const handoff = native.createHandoff({ secret: SECRET, relayed: () => true });
  const real = await runTurn(t, { handoff, frames: answer, project, headers: { [native.HANDOFF_HEADER]: SECRET, [native.CAPS_HEADER]: 'skills' } });
  assert.equal(real.events.at(-1).type, 'prepared');
  assert.equal(native.CAPS_HEADER in real.req.headers, false);
  // A project with no skills needs no capability.
  assert.equal((await runTurn(t, { requested: true, frames: answer })).events.at(-1).type, 'prepared');
});

// The chat-wide grants (R8): the grant, redeem and revoke bridges over the real approval registry (S9) and a scripted
// front. The executor below is a write executor as toolboxes.cjs runs one: inside the call's write fence, sending its
// outbound write through tool-write-fence.cjs send.
const { createApprovalRegistry, REGISTRY_PROTOCOL } = require('./rust-approval-registry.cjs');
const writeFence = require('./tool-write-fence.cjs');
// As chat.cjs permissionContext sends it: chat-grant-context.cjs binding over the chat's context from this start.
const QA_BINDING = require('./chat-grant-context.cjs').binding('qa-user', 'qa-chat-1', 'qa-scope',
  { canonicalChatId: 'qa-chat-1', holder: { kind: 'free' }, generation: '1', start: require('./chat-partial.cjs').START_ID, tombstoned: false });
const grantAsk = { user: 'qa-user', chat: 'qa-chat-1', scope: 'qa-scope', binding: QA_BINDING, exchangeKey: 'qa-x' };
const grantCall = (handle, extra = {}, grant = {}) => ({ user: 'qa-user', projectId: 'qa-project', name: 'qa_write', args: '{"name":"qa"}', allowed: ['qa_write'], routes: [],
  chatKey: 'qa-chat-1', exchangeKey: 'qa-x', grant: { handle, chat: 'qa-chat-1', scope: 'qa-scope', binding: QA_BINDING, ...grant }, ...extra });
const redeemed = () => ({ status: 200, body: { redeemed: true, protocol: REGISTRY_PROTOCOL, window_ms: 2000 } });

function grantBridge({ redeem = redeemed, registryParts = null, overrides = {} } = {}) {
  const { AsyncLocalStorage } = require('node:async_hooks');
  const as = new AsyncLocalStorage();
  const asked = [];
  let tickets = 0;
  const registry = createApprovalRegistry({ approvals: async (op, payload) => {
    asked.push([op, payload]);
    if (op === 'granted') return { status: 200, body: { granted: true, ticket: `qa-ticket-${tickets += 1}` } };
    if (op === 'redeem') return redeem(payload);
    if (op === 'revoke') return { status: 200, body: { revoked: true } };
    return { status: 404, body: {} };
  } });
  const clock = { t: 1_800_000_000_000 };
  const ctl = { hold: null, entered: null, workspaceUser: null };
  const writes = [], fences = [];
  const b = bridge({
    asUser: async (userId, fn) => as.run(userId, fn),
    currentWorkspace: () => ({ userId: ctl.workspaceUser || as.getStore(), revoked: false }),
    recordToolUse: (ws, name) => b.calls.push(['recordToolUse', ws.userId, name]),
    executeToolCall: async (project, name, args, allowed, signal, outcome, options) => {
      fences.push(options.writeFence || null);
      ctl.signal = signal;
      try {
        return await writeFence.run(options.writeFence, async () => {
          ctl.entered?.();
          if (ctl.hold) await ctl.hold;
          return writeFence.send(() => { writes.push([name, args, options.writeFence ? options.writeFence.open() : null]); return `QA ${name} wrote`; });
        });
      } catch (e) {
        if (e?.code !== writeFence.CODE) throw e;
        outcome.notRun = true; outcome.failed = true;
        return `ERROR: ${e.message}`;
      }
    },
    ...(registryParts ? registryParts(registry) : { chatWideApproved: registry.chatWideApproved, redeemChatGrant: registry.redeemChatGrant, revokeChatGrant: registry.revokeChatGrant }),
    now: () => clock.t,
    ...overrides,
  });
  const grant = async (extra = {}) => (await b.call(native.GRANT_PATH, { ...grantAsk, ...extra })).body;
  return { ...b, registry, asked, clock, ctl, writes, fences, grant, recorded: () => b.calls.filter(([k]) => k === 'recordToolUse') };
}

test('a grant handle is redeemed by its execute call, which writes inside the open fence and is counted once', async () => {
  const g = grantBridge();
  const got = await g.grant();
  assert.equal(got.granted, true);
  assert.match(got.handle, /^[0-9a-f]{32}$/);
  assert.deepEqual(Object.keys(QA_BINDING).sort(), ['canonicalChatId', 'context', 'scope', 'user']);
  assert.deepEqual(g.asked, [['granted', { user: 'qa-user', chat: 'qa-chat-1', scope: 'qa-scope', binding: QA_BINDING, protocol: REGISTRY_PROTOCOL }]]);
  assert.deepEqual(await g.call(native.EXECUTE_PATH, grantCall(got.handle, {}, { binding: JSON.parse(JSON.stringify(QA_BINDING)) })),
    { handled: true, status: 200, body: { text: 'QA qa_write wrote', failed: false } });
  assert.deepEqual(g.writes, [['qa_write', '{"name":"qa"}', true]], 'the write ran with the fence open');
  assert.deepEqual(g.asked.map(([op]) => op), ['granted', 'redeem']);
  assert.equal(g.asked[1][1].ticket, 'qa-ticket-1');
  assert.deepEqual(g.asked[1][1].binding, JSON.parse(JSON.stringify(QA_BINDING)), 'redeemed with the call\'s final binding');
  assert.deepEqual(g.recorded(), [['recordToolUse', 'qa-user', 'qa_write']]);
  assert.equal(g.fences[0].open(), false, 'the fence is retired when the call ends');
  // Single use: the same handle again runs nothing and asks the front nothing.
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(got.handle))).body, { redeem: 'refused' });
  assert.equal(g.writes.length, 1);
  assert.equal(g.asked.length, 2);
  assert.equal(g.recorded().length, 1);
  // A well-formed handle nobody was given.
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall('0'.repeat(32)))).body, { redeem: 'refused' });
});

test('a handle named by another user, chat, scope or exchange is refused, and is gone afterwards', async () => {
  const g = grantBridge();
  for (const [extra, grant] of [[{ user: 'qa-other' }, {}], [{}, { chat: 'qa-chat-2' }], [{}, { scope: 'qa-scope-2' }], [{ exchangeKey: 'qa-y' }, {}]]) {
    const { handle } = await g.grant();
    assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle, extra, grant))).body, { redeem: 'refused' }, JSON.stringify([extra, grant]));
    assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' }, 'single use, whatever happened');
  }
  assert.deepEqual(g.writes, []);
  assert.equal(g.asked.filter(([op]) => op === 'redeem').length, 0);
  assert.deepEqual(g.recorded(), []);
});

test('a once-only tool (the coworker page save) never runs under a grant handle, and the handle is spent', async () => {
  const g = grantBridge();
  const { handle } = await g.grant();
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle, { name: 'space_page_save', allowed: ['space_page_save'] }))).body, { redeem: 'refused' });
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' }, 'single use');
  assert.deepEqual(g.writes, []);
  assert.equal(g.asked.filter(([op]) => op === 'redeem').length, 0);
});

test('a grant handle expires after five minutes', async () => {
  const g = grantBridge();
  const late = (await g.grant()).handle, inTime = (await g.grant()).handle;
  g.clock.t += native.GRANT_HANDLE_TTL_MS - 1;
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(inTime))).body, { text: 'QA qa_write wrote', failed: false });
  g.clock.t += 1;
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(late))).body, { redeem: 'refused' });
  assert.equal(g.writes.length, 1);
});

test('grant handles are bounded per account and in all; a live one is never evicted, an expired one is swept', async () => {
  const g = grantBridge();
  const mine = [];
  for (let i = 0; i < 64; i += 1) { const got = await g.grant(); assert.equal(got.granted, true); mine.push(got.handle); }
  assert.deepEqual(await g.grant(), { granted: false });
  assert.equal(g.asked.length, 64, 'a full account does not ask the front');
  assert.equal((await g.grant({ user: 'qa-other' })).granted, true, 'other accounts are unaffected');
  // The oldest is still there.
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(mine[0]))).body, { text: 'QA qa_write wrote', failed: false });
  assert.equal((await g.grant()).granted, true, 'a redeemed handle frees its place');
  // 1024 in all: fill with more accounts.
  for (let u = 0; u < 15; u += 1) for (let i = 0; i < (u === 14 ? 63 : 64); i += 1) assert.equal((await g.grant({ user: `qa-user-${u}` })).granted, true);
  assert.deepEqual(await g.grant({ user: 'qa-third' }), { granted: false }, 'the whole map is full');
  g.clock.t += native.GRANT_HANDLE_TTL_MS;
  assert.equal((await g.grant({ user: 'qa-third' })).granted, true, 'expired handles are swept first');
  assert.equal((await g.grant()).granted, true);
});

test('a redeem the front refuses runs nothing (refused); one it cannot answer runs nothing (unavailable)', async () => {
  let answer = () => ({ status: 200, body: { redeemed: false, protocol: REGISTRY_PROTOCOL, window_ms: 2000 } });
  const g = grantBridge({ redeem: () => answer() });
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall((await g.grant()).handle))).body, { redeem: 'refused' });
  answer = () => ({ status: 503, body: { error: 'QA front unavailable' } });
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall((await g.grant()).handle))).body, { redeem: 'unavailable' });
  answer = () => { throw Object.assign(Error('QA connection refused'), { code: 'ECONNREFUSED' }); };
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall((await g.grant()).handle))).body, { redeem: 'unavailable' });
  assert.deepEqual(g.writes, []);
  assert.deepEqual(g.fences, [], 'the executor was never called');
  assert.deepEqual(g.recorded(), []);
});

test('a revoke at the front between the grant and the call refuses it before the redeem', async () => {
  const g = grantBridge();
  const { handle } = await g.grant();
  assert.equal(g.registry.frontRevoked('qa-user', 'qa-chat-1'), true);
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' });
  assert.deepEqual(g.asked.map(([op]) => op), ['granted']);
  assert.deepEqual(g.writes, []);
});

test('a revoke while the call runs, before its outbound write, stops the write: notRun, not counted', async () => {
  const g = grantBridge();
  const { handle } = await g.grant();
  let release;
  g.ctl.hold = new Promise((resolve) => { release = resolve; });
  const entered = new Promise((resolve) => { g.ctl.entered = resolve; });
  const running = g.call(native.EXECUTE_PATH, grantCall(handle));
  await entered;
  assert.equal(g.fences[0].open(), true);
  g.registry.frontRevoked('qa-user', 'qa-chat-1');
  release();
  const { status, body } = await running;
  assert.equal(status, 200);
  assert.equal(body.notRun, true);
  assert.equal(body.failed, true);
  assert.match(body.text, /^ERROR: The permission changed before the write was sent/);
  assert.deepEqual(g.writes, []);
  assert.deepEqual(g.recorded(), [], 'a call that did not run is not counted');
});

test('the abort bridge reaches a call running under a grant', async () => {
  const g = grantBridge();
  const { handle } = await g.grant();
  let release;
  g.ctl.hold = new Promise((resolve) => { release = resolve; });
  const entered = new Promise((resolve) => { g.ctl.entered = resolve; });
  const running = g.call(native.EXECUTE_PATH, grantCall(handle));
  await entered;
  assert.equal(g.ctl.signal.aborted, false);
  assert.equal((await g.call(native.ABORT_PATH, { user: 'qa-user', exchangeKey: 'qa-x' })).status, 204);
  assert.equal(g.ctl.signal.aborted, true);
  release();
  assert.equal((await running).status, 200);
});

test('without a grant, a call the executor reports as not run answers notRun and is not counted', async () => {
  const { call, calls } = bridge({ executeToolCall: async (_p, name, _a, _al, _s, outcome) => { outcome.notRun = true; outcome.failed = true; return `ERROR: QA ${name} not sent`; } });
  const body = { user: 'qa-user', projectId: 'qa-project', name: 'qa_write', args: '{}', allowed: ['qa_write'], routes: [], chatKey: 'qa-chat-1', exchangeKey: 'qa-x' };
  assert.deepEqual((await call(native.EXECUTE_PATH, body)).body, { text: 'ERROR: QA qa_write not sent', failed: true, notRun: true });
  assert.deepEqual(calls.filter(([k]) => k === 'recordToolUse'), []);
});

test('without the registry no grant is found, and a grant is never run unfenced', async () => {
  const none = grantBridge({ registryParts: () => ({}) });
  assert.deepEqual(await none.grant(), { granted: false });
  assert.equal((await none.call(native.REVOKE_PATH, { user: 'qa-user', chat: 'qa-chat-1' })).status, 503);
  const noRedeem = grantBridge({ registryParts: (r) => ({ chatWideApproved: r.chatWideApproved }) });
  const { handle } = await noRedeem.grant();
  assert.deepEqual((await noRedeem.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'unavailable' });
  assert.deepEqual((await noRedeem.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' }, 'the handle was used up');
  assert.deepEqual(noRedeem.writes, []);
  // The front says no grant; and a workspace that is not the user's never gets one.
  const g = grantBridge({ registryParts: (r) => ({ chatWideApproved: async () => false, redeemChatGrant: r.redeemChatGrant }) });
  assert.deepEqual(await g.grant(), { granted: false });
  const other = grantBridge();
  other.ctl.workspaceUser = 'qa-other';
  assert.deepEqual(await other.grant(), { granted: false });
  assert.deepEqual(other.asked, []);
});

test('the revoke bridge revokes the chat\'s grant at the front, as the user', async () => {
  const g = grantBridge();
  const { handle } = await g.grant();
  assert.deepEqual(await g.call(native.REVOKE_PATH, { user: 'qa-user', chat: 'qa-chat-1' }), { handled: true, status: 200, body: { revoked: true } });
  assert.deepEqual(g.asked.at(-1), ['revoke', { user: 'qa-user', chat: 'qa-chat-1' }]);
  // Node's epoch moved first: the handle found before it no longer redeems.
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' });
  const gone = grantBridge({ overrides: { asUser: async () => { throw Object.assign(Error('no such account'), { status: 404 }); } } });
  assert.deepEqual(await gone.call(native.REVOKE_PATH, { user: 'qa-user', chat: 'qa-chat-1' }), { handled: true, status: 404, body: { error: 'no such account' } });
  assert.deepEqual(await gone.call(native.GRANT_PATH, grantAsk), { handled: true, status: 404, body: { error: 'no such account' } });
});

test('the grant bridges refuse malformed requests (400) and anyone but the front (404)', async () => {
  const g = grantBridge();
  for (const bad of [{ user: '' }, { user: 7 }, { chat: '' }, { chat: 'x'.repeat(401) }, { scope: '' }, { scope: 'x'.repeat(201) }, { scope: 3 },
    { binding: null }, { binding: [] }, { binding: 'qa' }, { exchangeKey: '' }, { exchangeKey: undefined }, { exchangeKey: 'x'.repeat(201) }]) {
    assert.equal((await g.call(native.GRANT_PATH, { ...grantAsk, ...bad })).status, 400, JSON.stringify(bad));
  }
  for (const bad of [{ user: '' }, { chat: '' }, { chat: 3 }]) assert.equal((await g.call(native.REVOKE_PATH, { user: 'qa-user', chat: 'qa-chat-1', ...bad })).status, 400, JSON.stringify(bad));
  assert.equal(g.asked.length, 0);
  const { handle } = await g.grant();
  const call = grantCall(handle);
  for (const grant of [handle.toUpperCase(), 7, [], 'qa', { ...call.grant, handle: handle.toUpperCase() }, { ...call.grant, handle: handle.slice(1) }, { ...call.grant, handle: 1 },
    { ...call.grant, chat: '' }, { ...call.grant, scope: undefined }, { ...call.grant, binding: [] }, { ...call.grant, binding: null }]) {
    assert.equal((await g.call(native.EXECUTE_PATH, { ...call, grant })).status, 400, JSON.stringify(grant));
  }
  assert.equal((await g.call(native.EXECUTE_PATH, { ...call, exchangeKey: undefined })).status, 400, 'a grant call names its exchange');
  assert.equal((await g.call(native.GRANT_PATH, grantAsk, { trusted: false })).status, 404);
  assert.equal((await g.call(native.REVOKE_PATH, { user: 'qa-user', chat: 'qa-chat-1' }, { trusted: false })).status, 404);
  assert.equal((await g.call(native.EXECUTE_PATH, call, { trusted: false })).status, 404);
  // A malformed request leaves the handle in place.
  assert.deepEqual((await g.call(native.EXECUTE_PATH, call)).body, { text: 'QA qa_write wrote', failed: false });
});

test('an exchange stopped while the front redeems runs nothing (aborted), and the fence is retired', async () => {
  let release, askedRedeem;
  const redeemAsked = new Promise((resolve) => { askedRedeem = resolve; });
  const held = new Promise((resolve) => { release = resolve; });
  const fences = [];
  const g = grantBridge({ redeem: async () => { askedRedeem(); await held; return redeemed(); },
    registryParts: (r) => ({ chatWideApproved: r.chatWideApproved, revokeChatGrant: r.revokeChatGrant,
      redeemChatGrant: async (...a) => { const f = await r.redeemChatGrant(...a); fences.push(f); return f; } }) });
  const { handle } = await g.grant();
  const running = g.call(native.EXECUTE_PATH, grantCall(handle));
  await redeemAsked;
  assert.equal((await g.call(native.ABORT_PATH, { user: 'qa-user', exchangeKey: 'qa-x' })).status, 204);
  release();
  assert.deepEqual(await running, { handled: true, status: 200, body: { redeem: 'aborted' } });
  assert.deepEqual(g.writes, []);
  assert.deepEqual(g.fences, [], 'the executor was never called');
  assert.deepEqual(g.recorded(), []);
  assert.equal(fences.length, 1);
  assert.equal(typeof fences[0].open, 'function', 'the front redeemed it');
  assert.equal(fences[0].open(), false, 'the fence is retired (started)');
});

test('a redeemed fence already closed is retired once (unavailable); a workspace no longer the user\'s is refused before the redeem', async () => {
  let started = 0;
  const closed = grantBridge({ registryParts: (r) => ({ chatWideApproved: r.chatWideApproved, redeemChatGrant: async () => ({ open: () => false, started: () => { started += 1; } }) }) });
  assert.deepEqual((await closed.call(native.EXECUTE_PATH, grantCall((await closed.grant()).handle))).body, { redeem: 'unavailable' });
  assert.equal(started, 1);
  assert.deepEqual(closed.writes, []);
  assert.deepEqual(closed.fences, []);
  const g = grantBridge();
  const { handle } = await g.grant();
  g.ctl.workspaceUser = 'qa-other';
  assert.deepEqual((await g.call(native.EXECUTE_PATH, grantCall(handle))).body, { redeem: 'refused' });
  assert.deepEqual(g.asked.map(([op]) => op), ['granted'], 'the front was not asked to redeem');
  assert.deepEqual(g.writes, []);
  assert.deepEqual(g.recorded(), []);
});

// Requiring index.cjs starts the whole server, so this reads its source: the bridge gets the grant functions of the
// one approval registry chat.cjs gets (the epochs frontRevoked moves), not another registry or a wrapper.
test('index.cjs hands the tool bridge the approval registry\'s own grant functions', () => {
  const src = fs.readFileSync(path.join(__dirname, 'index.cjs'), 'utf8');
  assert.equal(src.match(/createApprovalRegistry\(/g).length, 1, 'one registry');
  const destructured = src.match(/^const \{([^}]*)\} = approvalRegistry;$/m);
  assert.ok(destructured, 'the registry functions are destructured from approvalRegistry');
  const names = destructured[1].split(',').map((n) => n.trim());
  const start = src.indexOf("require('./rust-chat-native.cjs').createToolBridge({");
  assert.ok(start > src.indexOf('const approvalRegistry = '), 'the bridge is made after the registry');
  const call = src.slice(start, src.indexOf('});', start));
  for (const fn of ['chatWideApproved', 'redeemChatGrant', 'revokeChatGrant']) {
    assert.ok(names.includes(fn), `${fn} is the registry's`);
    assert.match(call, new RegExp(`[{,\\s]${fn}\\s*,`), `${fn} is passed to createToolBridge as is`);
    assert.doesNotMatch(call, new RegExp(`${fn}\\s*:`), `${fn} is not replaced in the call`);
    assert.equal(src.match(new RegExp(`(?:const|let|var|function)\\s+${fn}\\b`, 'g')), null, `${fn} is declared nowhere else`);
  }
});

test('routeTargetKept: a local route without a cloud row is the executor\'s only for a front naming routed-local (#778)', () => {
  const named = new Set([native.ROUTED_LOCAL_CAP]);
  assert.equal(native.ROUTED_LOCAL_CAP, 'routed-local');
  assert.equal(native.routeTargetKept(null, named), false, 'no route target keeps nothing');
  assert.equal(native.routeTargetKept(undefined, new Set()), false);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: null }, named), false);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'sensitive-rule', detail: 'private-tools', row: null }, named), false);
  // Without the token, any route target keeps the turn, as before.
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: null }, new Set()), true);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: null }, new Set(['providers', 'skills'])), true);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: null }, null), true);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: null }, ['routed-local']), true, 'only a Set-like caps value names it');
  // A cloud route, or a local one that still carries a row, stays whatever the front names.
  assert.equal(native.routeTargetKept({ route: 'cloud', reason: 'mode', row: { id: 'qa-cloud' } }, named), true);
  assert.equal(native.routeTargetKept({ route: 'cloud', reason: 'mode', row: null }, named), true);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: { id: 'qa-cloud' } }, named), true);
  assert.equal(native.routeTargetKept({ reason: 'mode', row: null }, named), true);
  // In refusal(): the lifted target answers as no target; every other provider check is unchanged.
  const base = { chatIdNotText: false, deleted: false, diary: false, providerId: 'default', defaultProviderId: 'default', messages: [] };
  const local = { route: 'local', reason: 'mode', row: null };
  assert.equal(native.refusal({ ...base, routeTarget: native.routeTargetKept(local, named) }), null);
  assert.equal(native.refusal({ ...base, routeTarget: native.routeTargetKept(local, new Set()) }), 'provider');
  assert.equal(native.refusal({ ...base, machine: true, routeTarget: native.routeTargetKept(local, named) }), 'provider');
  assert.equal(native.refusal({ ...base, authorized: true, routeTarget: native.routeTargetKept(local, named) }), 'provider-key');
});

test('a turn routing modes kept local hands off only to a front naming routed-local; the routing line goes out before the cut (#778)', async (t) => {
  const deps = {
    autoRoles: () => ({ fast: 'qa-model', smart: 'qa-model' }),
    routingModes: { enabled: () => true, settings: () => ({ mode: 'local', whenSensitive: 'local', cloud: {} }), sensitivity: async () => ({ flagged: false }),
      chunkChars: () => 1000, maxChunks: () => 1, log() {}, awaitChoice: async () => ({ choice: 'local' }) },
  };
  const project = { routing: 'auto' };
  const plain = await runTurn(t, { frames: answer, project, deps });
  // The caps the front sends today (crates/chat-turn HANDOFF_CAPS), with and without the token.
  const today = ['skills', 'once', 'provenance', 'more-tools', 'retrieved-images', 'supervise', 'tool-gate', 'reasoner'];
  const kept = await runTurn(t, { requested: true, caps: today, frames: answer, project, deps });
  const handed = await runTurn(t, { requested: true, caps: [...today, 'routed-local'], frames: answer, project, deps });
  const routing = (out) => out.events.find((e) => e.type === 'meta')?.routing;
  for (const out of [plain, kept, handed]) assert.deepEqual(routing(out), { route: 'local', reason: 'mode' });
  // Without the token the turn runs here to its end, exactly as without the request.
  assert.equal(kept.events.some((e) => e.type === 'prepared'), false);
  assert.ok(kept.requests.length > 0);
  assert.deepEqual(stable(kept.events), stable(plain.events));
  // With it the turn ends at its preparation, the engine asked nothing, the wire Node would have sent.
  assert.equal(handed.requests.length, 0);
  const last = handed.events[handed.events.length - 1];
  assert.equal(last.type, 'prepared');
  // An Automatic turn routed Fast runs at Low (#1788): the engine call puts the Low hint first (reasoning-effort.cjs
  // requestBody, after the cut), so the frame carries the effort and the wire without the hint.
  const [hint, ...wire] = plain.requests[0].messages;
  assert.deepEqual(hint, { role: 'system', content: require('./reasoning-effort.cjs').HINTS.low });
  assert.equal(last.effort, 'low');
  assert.deepEqual(last.messages, wire);
  assert.deepEqual(last.tools, plain.requests[0].tools);
  assert.equal(last.auto, true);
});

// noevia-rs#566: a card answered after its client left carries its turn's token (turn-fence.cjs) to the execute
// bridge. A newer turn in the chat, or the chat's delete, that lands WHILE the call is in flight (after every check the
// front made, before the executor's outbound write) still stops the write: the fence is read again at that write.
test('a late approval\'s turn fence refuses a call superseded while it is in flight', async (t) => {
  const turnFence = require('./turn-fence.cjs');
  const fenceLib = require('./tool-write-fence.cjs');
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-turn-fence-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  let during = null;
  const sent = [];
  const { call } = bridge({
    currentWorkspace: () => ({ dir, userId: 'qa-user' }),
    // The real executor (toolboxes.cjs executeToolCall): the write is sent through the fence, after an await.
    executeToolCall: async (_p, name, _a, _al, _s, outcome, options) => {
      try {
        return await fenceLib.run(options.writeFence, async () => {
          await new Promise((r) => setImmediate(r));
          during?.();
          return fenceLib.send(() => { sent.push(name); return `QA ${name} written`; });
        });
      } catch (e) {
        if (e?.code !== fenceLib.CODE) throw e;
        outcome.notRun = true; outcome.failed = true;
        return `ERROR: ${e.message}`;
      }
    },
  });
  const body = (token, chat = 'qa-chat-fence') => ({ user: 'qa-user', projectId: 'qa-project', name: 'qa_write', args: '{}', allowed: ['qa_write'], routes: [],
    chatKey: chat, exchangeKey: 'qa-x-fence', turnFence: { chat, token } });

  // Still the newest turn: the call runs.
  let token = turnFence.start('qa-user', 'qa-chat-fence');
  let r = await call(native.EXECUTE_PATH, body(token));
  assert.equal(r.status, 200);
  assert.deepEqual(sent, ['qa_write']);
  assert.notEqual(r.body.notRun, true);

  // A newer turn (a resend in another tab) starts while the call is in flight: refused at the outbound write.
  token = turnFence.start('qa-user', 'qa-chat-fence');
  during = () => { turnFence.start('qa-user', 'qa-chat-fence'); };
  r = await call(native.EXECUTE_PATH, body(token));
  assert.equal(r.status, 200);
  assert.equal(r.body.notRun, true, JSON.stringify(r.body));
  assert.deepEqual(sent, ['qa_write'], 'the superseded write was not sent');

  // The chat is deleted while the call is in flight: refused the same way.
  token = turnFence.start('qa-user', 'qa-chat-fence');
  during = () => { fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify([require('./chat-lists.cjs').safeChatId('qa-chat-fence')])); };
  const tombstoned = () => require('./chat-lists.cjs').readTombstones(dir).has(require('./chat-lists.cjs').safeChatId('qa-chat-fence'));
  r = await call(native.EXECUTE_PATH, body(token));
  assert.ok(tombstoned(), 'the synthetic tombstone is the one chat-lists reads');
  assert.equal(r.body.notRun, true, JSON.stringify(r.body));
  assert.deepEqual(sent, ['qa_write']);
  fs.rmSync(path.join(dir, 'deleted-chats.json'));
  during = null;

  // Superseded before it arrives (or a token from another chat, or none this process knows): not run at all.
  const stale = turnFence.start('qa-user', 'qa-chat-fence');
  turnFence.start('qa-user', 'qa-chat-fence');
  r = await call(native.EXECUTE_PATH, body(stale));
  assert.deepEqual(r.body, { redeem: 'aborted' });
  const other = turnFence.start('qa-user', 'qa-chat-other');
  assert.deepEqual((await call(native.EXECUTE_PATH, body(other))).body, { redeem: 'aborted' });
  assert.deepEqual((await call(native.EXECUTE_PATH, body('0'.repeat(32)))).body, { redeem: 'aborted' });
  assert.deepEqual(sent, ['qa_write']);

  // Malformed: 400, never run.
  for (const bad of [{ chat: 'qa-chat-fence' }, { chat: 'qa-chat-fence', token: 'QA' }, { token: stale }, 'qa', 7])
    assert.equal((await call(native.EXECUTE_PATH, { ...body(stale), turnFence: bad })).status, 400, JSON.stringify(bad));
  assert.deepEqual(sent, ['qa_write']);
});

test('the turn fence keeps the newest turn per account and chat, and a grant\'s fence inside it', () => {
  const turnFence = require('./turn-fence.cjs');
  assert.equal(turnFence.start('', 'qa-chat'), null);
  assert.equal(turnFence.start('qa-user', ''), null);
  const a = turnFence.start('qa-user-tf', 'qa-chat-tf');
  assert.match(a, turnFence.TOKEN);
  assert.equal(turnFence.latest('qa-user-tf', 'qa-chat-tf', a), true);
  assert.equal(turnFence.latest('qa-user-tf-2', 'qa-chat-tf', a), false, 'another account');
  const b = turnFence.start('qa-user-tf', 'qa-chat-tf');
  assert.equal(turnFence.latest('qa-user-tf', 'qa-chat-tf', a), false);
  assert.equal(turnFence.latest('qa-user-tf', 'qa-chat-tf', b), true);
  let innerOpen = true, started = 0;
  const f = turnFence.fence('qa-user-tf', 'qa-chat-tf', b, { inner: { open: () => innerOpen, started: () => { started += 1; } } });
  assert.equal(f.open(), true);
  innerOpen = false;
  assert.equal(f.open(), false, 'a revoked grant closes it');
  f.started();
  assert.equal(started, 1);
  assert.equal(turnFence.fence('qa-user-tf', 'qa-chat-tf', b, { deleted: () => { throw Error('QA'); } }).open(), false, 'a delete check that throws closes it');
});

test('a turn hands off its turn fence only to a front naming the capability', () => {
  assert.equal(native.TURN_FENCE_CAP, 'turn-fence');
  const turn = { startedAt: 1, model: 'qa-model', effort: 'default', providerId: 'qa-provider', upstreamUrl: 'http://127.0.0.1:9/v1', limitScope: 'qa',
    messages: [], tools: [], routes: [], writes: [], public: [], automaticOnlyWrites: [], chatId: 'qa-chat', title: null, message: 'QA', streamIdleMs: 0 };
  assert.equal('turnFence' in native.preparedTurn(turn).chat, false, 'absent without one (the earlier frame)');
  assert.equal('turnFence' in native.preparedTurn({ ...turn, turnFence: null }).chat, false);
  assert.equal(native.preparedTurn({ ...turn, turnFence: 'a'.repeat(32) }).chat.turnFence, 'a'.repeat(32));
  const src = require('node:fs').readFileSync(require('node:path').join(__dirname, 'chat.cjs'), 'utf8');
  assert.match(src, /turnFence: handoffCaps\.has\(native\.TURN_FENCE_CAP\) \? execution\.turnFence : null/);
  assert.match(src, /execution\.turnFence = require\('\.\/turn-fence\.cjs'\)\.start\(authn\?\.user\?\.id/);
});

// noevia-rs#566 (review P1/P2): the execute bridge feeding the REAL executor (toolboxes.cjs executeToolCall) and the
// real delegated dispatchers: the coworker page save (specialist-page-save.cjs), Drive through the front
// (gdrive-tools.cjs) and MCP through the front (mcp-wiring.cjs). Each turn is superseded, cancelled or revoked after
// the bridge's last check and the dispatch check, just before that dispatcher's own outbound write: nothing is sent.
// The front is the effect boundary of all three: it gets the call's lease (`writeFence`), awaits its own credentials,
// then asks the fence bridge (FENCE_PATH) and writes only on `open: true`, else answers 409 {fenced: true}, as the
// front does (noevia-rs write_fence.rs). So each closer also runs at the front, after core's send: nothing is written.
test('a held approval is fenced at every real write dispatch: page save, Drive and MCP', async (t) => {
  const { AsyncLocalStorage } = require('node:async_hooks');
  const turnFence = require('./turn-fence.cjs');
  const { createToolboxes } = require('./toolboxes.cjs');
  const { createPageSave, PROJECT_PREFIX } = require('./specialist-page-save.cjs');
  const { createDriveTools } = require('./gdrive-tools.cjs');
  const { createMcpWiring, createCredentialOriginCheck } = require('./mcp-wiring.cjs');
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-turn-fence-dispatch-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const scope = new AsyncLocalStorage();
  const sent = [];
  // Runs once each dispatcher has started, before its outbound write (a check of its own, read synchronously).
  let during = null;
  const hook = () => { const f = during; during = null; f?.(); };
  // Runs at the front, after core sent the write and after the front's own awaits, before it asks the fence.
  let atFront = null;
  let bridgeCall = null;
  const front = async (name, payload, ok) => {
    if (!writeFences.LEASE.test(payload?.writeFence ?? '')) { sent.push(`${name}: no lease`); return ok; }
    await new Promise((r) => setTimeout(r, 1));
    const f = atFront; atFront = null; f?.();
    const asked = await bridgeCall(native.FENCE_PATH, { id: payload.writeFence });
    if (asked.status !== 200 || asked.body?.open !== true) return { status: 409, body: { fenced: true } };
    sent.push(name);
    return ok;
  };
  const writeFences = require('./tool-write-fence.cjs');
  const pageSave = createPageSave({ store: { specialistPageSave: (payload) => front('space_page_save', payload, { status: 200, body: { pageId: 'qa-page', spaceId: 'qa-space', title: 'QA', link: '/qa' } }) } });
  const drive = createDriveTools({ accounts: { forUser: () => { throw Error('QA: Drive runs at the front'); } }, warn() {},
    native: { enabled: () => { hook(); return true; }, tool: (payload) => front(payload.name, payload, { status: 200, body: { text: 'QA saved' } }), async target() { return { status: 200, body: {} }; } } });
  const offers = [{ name: 'project_edit_file', server: 'noevia', readOnly: null, tool: { type: 'function', function: { name: 'project_edit_file', description: 'QA', parameters: { type: 'object', properties: {} } } } }];
  const wiring = createMcpWiring({
    servers: [{ id: 'noevia', url: 'http://127.0.0.1:9/mcp', auth: 'internal' }],
    mcp: { resultToText: () => 'QA', async connect() { throw Error('QA: MCP runs at the front'); }, async callTool() {}, async disconnect() {} },
    discovery: { discover: async () => ({ version: 1, incarnation: 'qa', generation: 1, enabled: true, error: null, discoveredAt: 1, failedAt: 0, remoteFailStreak: 0,
      servers: [{ id: 'noevia', url: 'http://127.0.0.1:9/mcp', auth: 'internal', error: null, discoveredAt: 1, toolCount: 1 }], offers, boxes: [] }) },
    directoryMcp: { asServers: () => [], boxFor: () => null, headersFor: () => ({}), signal: () => 's' },
    mcpOAuth: { connected: () => true, tokenFor: async () => null, session: async () => null },
    mcpKeys: { hasKey: () => false, headers: async () => ({}) },
    directoryUrlAllowed: async () => true, credentialOriginAllowed: createCredentialOriginCheck('https://cloud.example.test'),
    scope, storageFor: () => null, isWriteTool: () => true, internal: { mintToken: () => 'qa-minted' }, internalKey: 'k',
    reduceToolResult: (text) => ({ text, reduced: false }), resultCap: 8000, logger: { log() {}, warn() {} }, directoryCheckMs: 0,
    nativeCalls: { enabled: () => { hook(); return true; }, call: (payload) => front(payload.name, payload, { status: 200, body: { text: 'QA edited', reduce: false } }) },
  });
  await wiring.discoverMcpTools(true);
  const boxes = createToolboxes({ serverRemote: () => false, scope, workspace: () => ({ dir }), driveTools: drive, specialistTools: pageSave, mcpTools: () => new Map([['project_edit_file', {}]]),
    executeMcp: (name, args, signal, serverId) => wiring.executeMcpToolCall(name, args, signal, serverId) });
  const project = { id: `${PROJECT_PREFIX}qa` };
  // The page save reads the account first: the hook runs there, after the dispatch check.
  const user = { get id() { hook(); return 'qa-user'; } };
  const { call } = bridge({
    currentWorkspace: () => ({ dir, userId: 'qa-user' }),
    getProject: (id) => (id === project.id ? project : null),
    asUser: async (_u, fn) => scope.run({ workspace: { userId: 'qa-user' }, authn: { user }, internalCallProject: null, internalEditTarget: null }, fn),
    executeToolCall: boxes.executeToolCall,
    isWriteTool: () => true,
  });
  bridgeCall = call;
  const chat = 'qa-chat-dispatch';
  const ARGS = { space_page_save: { title: 'QA', content: 'QA' }, drive_update_file: { fileId: 'qa', content: 'QA' }, project_edit_file: { name: 'qa.md' } };
  const body = (name, token, extra = {}) => ({ user: 'qa-user', projectId: project.id, name, args: JSON.stringify(ARGS[name]), allowed: [name], routes: [],
    chatKey: chat, exchangeKey: `qa-x-${name}`, held: true, turnFence: { chat, token, approvedAt: Date.now() }, ...extra });

  for (const name of Object.keys(ARGS)) {
    // Still the newest turn, approved just now: the write is sent.
    await new Promise((r) => setTimeout(r, 2));
    let token = turnFence.start('qa-user', chat);
    let r = await call(native.EXECUTE_PATH, body(name, token));
    assert.equal(r.status, 200, `${name}: ${JSON.stringify(r.body)}`);
    assert.notEqual(r.body.notRun, true, `${name}: ${JSON.stringify(r.body)}`);
    assert.deepEqual(sent, [name], name);
    sent.length = 0;

    // A newer turn, the chat's grants revoked, or the chat deleted, just before the dispatcher's outbound write.
    const closers = {
      superseded: () => { turnFence.start('qa-user', chat); },
      revoked: () => { turnFence.revoke('qa-user', chat); },
      deleted: () => { fs.writeFileSync(path.join(dir, 'deleted-chats.json'), JSON.stringify([require('./chat-lists.cjs').safeChatId(chat)])); },
    };
    for (const where of ['dispatch', 'front']) {
      for (const [why, close] of Object.entries(closers)) {
        // Answered after any revoke of the step before.
        await new Promise((r) => setTimeout(r, 2));
        token = turnFence.start('qa-user', chat);
        const approvedAt = Date.now();
        if (where === 'dispatch') during = close; else atFront = close;
        r = await call(native.EXECUTE_PATH, body(name, token, { turnFence: { chat, token, approvedAt } }));
        assert.equal(r.status, 200, `${name} ${why} at ${where}`);
        assert.equal(r.body.notRun, true, `${name} ${why} at ${where}: ${JSON.stringify(r.body)}`);
        assert.deepEqual(sent, [], `${name} ${why} at ${where}: nothing was written`);
        fs.rmSync(path.join(dir, 'deleted-chats.json'), { force: true });
      }

      // Cancelled (the call's signal aborted: the front's call gone) just before the write: nothing is written.
      await new Promise((r) => setTimeout(r, 2));
      token = turnFence.start('qa-user', chat);
      let res = null;
      const cancel = () => { res.emit('close'); };
      if (where === 'dispatch') during = cancel; else atFront = cancel;
      r = await call(native.EXECUTE_PATH, body(name, token), { onRes: (x) => { res = x; } });
      assert.equal(r.body.notRun, true, `${name} cancelled at ${where}: ${JSON.stringify(r.body)}`);
      assert.deepEqual(sent, [], `${name} cancelled at ${where}: nothing was written`);
    }
  }
  during = null;
  atFront = null;
  // Every lease ended with its send; one that ended is closed.
  assert.equal(writeFences.leases(), 0);
  assert.deepEqual((await call(native.FENCE_PATH, { id: '0'.repeat(32) })).body, { open: false });
  assert.deepEqual((await call(native.FENCE_PATH, { id: 'not-a-lease' })).body, { open: false });
});

// noevia-rs#566 (review P1): every revoke this process learns of closes a held approval answered up to it, as the native
// revoke bridge does: the front's acknowledged revoke (approval-revocation.cjs, a chat's or, for a project deletion,
// all the account's) and core's own revokeChatGrant (rust-approval-registry.cjs, as chat.cjs revokes after a failed
// target check). Through the real route and registry to the execute bridge.
test('a held approval lapses on the front\'s acknowledged revoke and on core\'s own revoke', async (t) => {
  const http = require('node:http');
  const turnFence = require('./turn-fence.cjs');
  const { createApprovalRegistry, REGISTRY_PROTOCOL } = require('./rust-approval-registry.cjs');
  const { createRevocationRoute, PREFIX } = require('./approval-revocation.cjs');
  const { json, readJson } = require('./http.cjs');
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-turn-fence-revoke-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const registry = createApprovalRegistry({ approvals: async (op) => ({ status: 200, body: op === 'revoke' ? { revoked: true } : {} }) });
  const route = createRevocationRoute({ secret: SECRET, registry, json, readJson });
  const server = http.createServer((req, res) => route(req, res));
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  t.after(() => new Promise((r) => server.close(r)));
  const ack = (chat) => fetch(`http://127.0.0.1:${server.address().port}${PREFIX}`, { method: 'POST',
    headers: { 'content-type': 'application/json', 'x-noevia-store-token': SECRET }, body: JSON.stringify({ user: 'qa-user', chat, protocol: REGISTRY_PROTOCOL }) });
  const ran = [];
  const { call } = bridge({ currentWorkspace: () => ({ dir, userId: 'qa-user' }), executeToolCall: async (_p, name) => { ran.push(name); return 'QA'; },
    isWriteTool: () => true, revokeChatGrant: registry.revokeChatGrant });
  const run = (chat, token, approvedAt) => call(native.EXECUTE_PATH, { user: 'qa-user', projectId: 'qa-project', name: 'qa_write', args: '{}', allowed: ['qa_write'],
    routes: [], chatKey: chat, exchangeKey: 'qa-x-revoke', held: true, turnFence: { chat, token, approvedAt } });
  const settle = () => new Promise((r) => setTimeout(r, 2));
  const revokes = {
    'the front\'s chat revoke': async (chat) => { assert.equal((await ack(chat)).status, 200); },
    'the front\'s account-wide revoke': async () => { assert.equal((await ack(null)).status, 200); },
    'core\'s own revoke': async (chat) => { assert.equal(await registry.revokeChatGrant('qa-user', chat), true); },
  };
  for (const [why, revoke] of Object.entries(revokes)) {
    const chat = `qa-chat-revoke-${Object.keys(revokes).indexOf(why)}`;
    await settle();
    const token = turnFence.start('qa-user', chat);
    const approvedAt = Date.now();
    await settle();
    await revoke(chat);
    assert.deepEqual((await run(chat, token, approvedAt)).body, { redeem: 'aborted' }, why);
    // An approval answered after the revoke still runs.
    await settle();
    assert.equal((await run(chat, token, Date.now())).body.text, 'QA', why);
  }
  assert.deepEqual(ran, ['qa_write', 'qa_write', 'qa_write']);
});

test('a held approval without its fence, expired or revoked, and an unfenced write in a fenced chat run nothing', async (t) => {
  const turnFence = require('./turn-fence.cjs');
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-turn-fence-held-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const ran = [];
  const { call } = bridge({
    currentWorkspace: () => ({ dir, userId: 'qa-user' }),
    executeToolCall: async (_p, name) => { ran.push(name); return 'QA'; },
    isWriteTool: (name) => name === 'qa_write',
  });
  const chat = 'qa-chat-held';
  const token = turnFence.start('qa-user', chat);
  const base = { user: 'qa-user', projectId: 'qa-project', name: 'qa_write', args: '{}', allowed: ['qa_write', 'qa_read'], routes: [], chatKey: chat, exchangeKey: 'qa-x-held' };
  const aborted = { redeem: 'aborted' };
  // Held, with no fence or a null one, or a fence without the approval's time: refused, not run (an older front).
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true })).body, aborted);
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: null })).body, aborted);
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: { chat, token } })).body, aborted);
  // Expired, or answered in the future.
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: { chat, token, approvedAt: Date.now() - turnFence.HELD_TTL_MS - 1000 } })).body, aborted);
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: { chat, token, approvedAt: Date.now() + 10 * 60 * 1000 } })).body, aborted);
  // Revoked at or after the answer (the revoke bridge).
  const approvedAt = Date.now() - 5;
  await call(native.REVOKE_PATH, { user: 'qa-user', chat });
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: { chat, token, approvedAt } })).body, aborted);
  // A write in a chat fenced here with no fence, or another chat's fence: refused. A read still runs unfenced.
  assert.deepEqual((await call(native.EXECUTE_PATH, base)).body, aborted);
  const other = turnFence.start('qa-user', 'qa-chat-held-other');
  assert.deepEqual((await call(native.EXECUTE_PATH, { ...base, turnFence: { chat: 'qa-chat-held-other', token: other } })).body, aborted);
  assert.deepEqual(ran, []);
  assert.equal((await call(native.EXECUTE_PATH, { ...base, name: 'qa_read' })).body.text, 'QA');
  // Answered after the revoke, the newest turn's held approval runs; so does its unheld write with the fence.
  await new Promise((r) => setTimeout(r, 2));
  assert.equal((await call(native.EXECUTE_PATH, { ...base, held: true, turnFence: { chat, token, approvedAt: Date.now() } })).body.text, 'QA');
  assert.equal((await call(native.EXECUTE_PATH, { ...base, turnFence: { chat, token } })).body.text, 'QA');
  assert.deepEqual(ran, ['qa_read', 'qa_write', 'qa_write']);
  // Malformed: 400.
  for (const bad of [{ held: 'yes' }, { turnFence: { chat, token, approvedAt: 'now' } }, { turnFence: { chat, token, approvedAt: -1 } }])
    assert.equal((await call(native.EXECUTE_PATH, { ...base, ...bad })).status, 400, JSON.stringify(bad));
});

test('row 53: the prepared frame carries route.source, and an unknown one reads as default', () => {
  const f = (routeSource) => native.preparedTurn({ startedAt: 1, model: 'qa-model', effort: 'default', providerId: 'qa-provider', messages: [], tools: [], routes: [], writes: [], public: [], routeSource }).route;
  for (const s of ['decision_model', 'decision_model_unavailable', 'decision_model_timeout', 'manual', 'role_pin', 'default']) assert.deepEqual(f(s), { source: s });
  for (const bad of [undefined, 'x', 7, null]) assert.deepEqual(f(bad), { source: 'default' });
});

// ── #844 PR-C: external rows and cloud routes for a front naming `providers` and `egress-gate-v1` ──────────────────
const EGRESS_BASE = { chatIdNotText: false, deleted: false, diary: false, compactOnly: false, providerId: 'qa-external', defaultProviderId: 'default',
  machine: false, external: true, chatgpt: false, routeTarget: false, routeCloud: false, routingCloudRow: false, authorized: true, attachedImages: 0, retrievedImages: false,
  messages: [{ role: 'user', content: 'x' }], provenance: false, framingReasoner: false, narrowed: false, gate: false, supervision: false, injected: false, pageSave: false };
const EGRESS_CLOUD = { ...EGRESS_BASE, providerId: 'qa-cloud', routeTarget: true, routeCloud: true };
const QA_EGRESS_ROWS = { 'qa-external': { id: 'qa-external', label: 'QA External', baseUrl: 'https://qa-external.invalid/v1', external: true },
  'qa-cloud': { id: 'qa-cloud', label: 'QA Cloud', baseUrl: 'https://qa-cloud.invalid/v1', shared: true } };
const qaEgressProvider = (id) => structuredClone(QA_EGRESS_ROWS[id] || { id: 'default', baseUrl: 'http://qa-engine.invalid', label: 'QA engine' });
// The routing-modes seams (index.cjs routingModes) for an Automatic turn in `mode`, with a synthetic cloud row.
const qaRoutingDeps = (mode, verdict = { flagged: false }) => ({
  autoRoles: () => ({ fast: 'qa-model', smart: 'qa-model' }), getProvider: qaEgressProvider,
  routingModes: { enabled: () => true, settings: () => ({ mode, whenSensitive: 'local', cloud: { providerId: 'qa-cloud', fast: 'qa-cloud-fast', smart: 'qa-cloud-smart', code: '' } }),
    sensitivity: async () => verdict, chunkChars: () => 1000, maxChunks: () => 1, log() {}, awaitChoice: async () => ({ choice: 'local' }), setChatFlags() {} },
});
// noevia-core#443: an egress row's turn also needs the turn-fence token (egressRow `turnFenceCap`).
const EGRESS_CAPS = ['providers', 'egress-gate-v1', 'turn-fence'];
const prepared = (out) => out.events.find((e) => e.type === 'prepared') || null;

test('egress row handed off only with both caps', async (t) => {
  assert.equal(native.EGRESS_CAP, 'egress-gate-v1');
  for (const facts of [EGRESS_BASE, EGRESS_CLOUD]) {
    // Neither, one or the other cap: as before (the row, then its key).
    for (const caps of [{}, { providers: true }, { egressGate: true }, { providers: 'yes', egressGate: true }, { providers: true, egressGate: 1 }]) {
      const t1 = { ...facts, turnFenceCap: true, ...caps };
      assert.equal(native.egressRow(t1), false, JSON.stringify(caps));
      assert.equal(native.frontRow(t1), false);
      assert.equal(native.refusal(t1), 'provider', JSON.stringify(caps));
    }
    // Both: the row and its key are the front's.
    const both = { ...facts, providers: true, egressGate: true, turnFenceCap: true };
    assert.equal(native.egressRow(both), true);
    assert.equal(native.plainProviderRow(both), false, 'not a plain row');
    assert.equal(native.frontRow(both), true);
    assert.equal(native.refusal(both), null);
    // Every other reason still keeps it here.
    assert.equal(native.refusal({ ...both, diary: true }), 'diary');
    assert.equal(native.refusal({ ...both, provenance: true }), 'provenance');
  }
  // Never the default row, never a route target that is not a cloud route with its row, never a row that is not external.
  const both = { ...EGRESS_BASE, providers: true, egressGate: true, turnFenceCap: true };
  for (const change of [{ providerId: 'default' }, { routeTarget: true }, { routeTarget: true, routeCloud: 'yes' }, { external: false }]) {
    assert.equal(native.egressRow({ ...both, ...change }), false, JSON.stringify(change));
  }
  assert.equal(native.egressRow(null), false);

  // Through handleChat: an external row's turn hands off only to a front naming both, with its egress facts.
  const project = { routing: 'manual', provider: 'qa-external' };
  const deps = { getProvider: qaEgressProvider };
  const plain = await runTurn(t, { frames: answer, project, deps });
  assert.ok(plain.requests.length > 0);
  for (const caps of [['providers'], ['egress-gate-v1']]) {
    const kept = await runTurn(t, { requested: true, caps, frames: answer, project, deps });
    assert.equal(prepared(kept), null, caps.join());
    assert.deepEqual(stable(kept.events), stable(plain.events), 'exactly as without the request');
  }
  const handed = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
  assert.equal(handed.requests.length, 0);
  const f = prepared(handed);
  assert.ok(f);
  assert.equal(f.provider.id, 'qa-external');
  assert.equal(JSON.stringify(f).includes('apiKey'), false);
  assert.deepEqual(Object.keys(f.egress), ['routeCloud', 'hybridUngranted', 'privateStripped', 'privateTools', 'publicTools']);
  assert.equal(f.egress.routeCloud, false);
  assert.equal(f.egress.hybridUngranted, false);
  assert.equal(f.egress.privateStripped, false);
  assert.ok(f.egress.privateTools.includes('read_project_file'));
});

test('machine and chatgpt never lifted', () => {
  for (const facts of [EGRESS_BASE, EGRESS_CLOUD]) {
    const both = { ...facts, providers: true, egressGate: true, turnFenceCap: true };
    for (const change of [{ machine: true }, { chatgpt: true }, { machine: true, chatgpt: true }]) {
      const t1 = { ...both, ...change };
      assert.equal(native.egressRow(t1), false, JSON.stringify(change));
      assert.equal(native.frontRow(t1), false, JSON.stringify(change));
      assert.equal(native.refusal(t1), 'provider', JSON.stringify(change));
    }
  }
  // The sign-in row stays held by core's own lock, whatever the front names.
  const signin = { ...EGRESS_BASE, providerId: 'qa-signin', chatgpt: true, providers: true, egressGate: true, turnFenceCap: true, signin: true, signinSwitch: true };
  assert.equal(native.SIGNIN_EGRESS_AT_BRIDGE, false);
  assert.equal(native.frontRow(signin), false);
  assert.equal(native.refusal(signin), 'provider');
});

test('frame carries egress for cloud route', async (t) => {
  // A granted cloud route (mode cloud): the cloud row is the front's, the frame names the route and chat.cjs's names.
  const project = { routing: 'auto' };
  const kept = await runTurn(t, { requested: true, caps: ['providers'], frames: answer, project, deps: qaRoutingDeps('cloud') });
  assert.equal(prepared(kept), null, 'a cloud route stays here without the egress cap');
  const handed = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps: qaRoutingDeps('cloud') });
  assert.equal(handed.requests.length, 0);
  const f = prepared(handed);
  assert.ok(f);
  assert.equal(f.provider.id, 'qa-cloud');
  assert.equal(JSON.stringify(f).includes('apiKey'), false);
  assert.equal(f.egress.routeCloud, true);
  assert.equal(f.egress.hybridUngranted, false);
  assert.equal(f.egress.privateStripped, false);
  const { privateTools, publicTools } = f.egress;
  assert.ok(privateTools.includes('read_project_file'));
  assert.ok(privateTools.every((n) => typeof n === 'string' && !publicTools.includes(n)), 'never both');
  // Every offered tool is classified by the same rules as chat.cjs (toolModes over allToolboxes()).
  const toolModes = require('./tools-mode.cjs');
  for (const name of f.tools.map((x) => x.function.name)) {
    if (toolModes.PRIVATE_CORE_TOOLS.has(name)) assert.ok(privateTools.includes(name), name);
  }
  // An ungranted hybrid route on a project with files: the private boxes and the project reader are taken off.
  const hybrid = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project: { routing: 'auto', files: [{ name: 'qa-notes.txt', content: 'QA notes.' }] },
    deps: qaRoutingDeps('hybrid') });
  const h = prepared(hybrid);
  assert.ok(h);
  assert.deepEqual([h.egress.routeCloud, h.egress.hybridUngranted, h.egress.privateStripped], [true, true, true]);
  assert.equal(h.tools.some((x) => x.function.name === 'read_project_file'), false);

  // The frame's egress is exactly typed; absent unless given.
  const turn = { startedAt: 1, model: 'qa-model', effort: 'default', providerId: 'qa-cloud', providerLabel: 'QA Cloud', upstreamUrl: 'https://qa-cloud.invalid/v1/chat/completions',
    limitScope: 'qa', messages: [], tools: [], routes: [], writes: [], public: [], automaticOnlyWrites: [], chatId: 'qa-chat', contextId: 'qa-chat', chatKey: 'qa-chat',
    title: { chatId: 'qa-chat', listId: null, firstMessage: 'QA', firstReply: '', enabled: false }, message: 'QA', streamIdleMs: 0 };
  assert.equal('egress' in native.preparedTurn(turn), false);
  assert.equal('egress' in native.preparedTurn({ ...turn, egress: null }), false);
  assert.deepEqual(native.preparedTurn({ ...turn, egress: { routeCloud: 'yes', hybridUngranted: true, privateStripped: 1, privateTools: ['a', 2, null], publicTools: 'b' } }).egress,
    { routeCloud: false, hybridUngranted: false, privateStripped: false, privateTools: ['a'], publicTools: [] });
});

test('routeTargetKept unchanged for local', async (t) => {
  const named = new Set([...EGRESS_CAPS, 'routed-local']);
  const local = { route: 'local', reason: 'mode', row: null };
  // The egress cap changes nothing for a local route: only routed-local lifts it.
  assert.equal(native.routeTargetKept(local, new Set(EGRESS_CAPS)), true);
  assert.equal(native.routeTargetKept(local, named), false);
  assert.equal(native.routeTargetKept({ route: 'local', reason: 'mode', row: { id: 'qa-cloud' } }, named), true);
  assert.equal(native.routeTargetKept({ route: 'cloud', reason: 'mode', row: { id: 'qa-cloud' } }, named), true, 'a cloud route stays a route target');
  // A kept local route is not an egress row.
  const keptLocal = { ...EGRESS_BASE, providerId: 'default', external: false, routeTarget: true, routeCloud: false, authorized: false, providers: true, egressGate: true, turnFenceCap: true };
  assert.equal(native.egressRow(keptLocal), false);
  assert.equal(native.refusal(keptLocal), 'provider');
  // Through handleChat: a hybrid route kept local hands off as before (routed-local), with no egress facts.
  const deps = qaRoutingDeps('hybrid', { flagged: true, flag: 'router' });
  const project = { routing: 'auto' };
  const withoutLocal = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
  assert.equal(prepared(withoutLocal), null);
  const handed = await runTurn(t, { requested: true, caps: [...EGRESS_CAPS, 'routed-local'], frames: answer, project, deps });
  const f = prepared(handed);
  assert.ok(f);
  assert.equal(f.provider.id, 'default');
  assert.equal('egress' in f, false);
});

// ── noevia-core#443 / noevia-rs#922 F2: the bridge's own egress rules, and a manual pick of the routing cloud row ──────
const PRIVATE_REFUSAL = (name) => `ERROR: ${name} reads private data and is not available while this chat answers through a cloud model. It was not run. Do not retry it; tell the user they can switch this chat to a local model.`;
const qaCall = (name, extra = {}) => ({ user: 'qa-user', projectId: 'qa-project', name, args: '{}', allowed: [name], routes: [], chatKey: 'qa-chat-1', exchangeKey: 'qa-x', ...extra });

// The turn-fence token a handed-off turn's frame carries (chat.turnFence), and a call naming it.
const tokenOf = (out) => prepared(out)?.chat?.turnFence || null;
const fenced = (token, chat = 'qa-chat-1') => ({ turnFence: { chat, token } });
// A call naming its turn's fence runs only in a workspace whose chat is not deleted (noevia-rs#566): a real, empty one.
const QA_EGRESS_WS = { userId: 'qa-user', revoked: false, dir: fs.mkdtempSync(path.join(os.tmpdir(), 'qa-egress-turns-')) };
const egressBridge = (overrides = {}) => bridge({ egressTurns: native.egressTurns, currentWorkspace: () => QA_EGRESS_WS, ...overrides });

test('bridged private tool refused on an ungranted cloud route even when the front lets it through (#443)', async (t) => {
  // An ungranted hybrid cloud route hands off to a front naming the egress gate (as 'frame carries egress for cloud route').
  const hybrid = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project: { routing: 'auto', files: [{ name: 'qa-notes.txt', content: 'QA notes.' }] },
    deps: qaRoutingDeps('hybrid') });
  const f = prepared(hybrid);
  assert.ok(f);
  assert.deepEqual([f.egress.routeCloud, f.egress.hybridUngranted], [true, true]);
  const token = tokenOf(hybrid);
  assert.match(token, /^[0-9a-f]{32}$/);
  // The front sends the private reads anyway (its own gate let them through): the core bridge refuses them, runs nothing,
  // counts nothing, and audits as chat.cjs does.
  const audits = [];
  const { call, calls } = egressBridge({ audit: (...a) => audits.push(a) });
  for (const name of ['read_project_file', 'drive_read_file']) {
    assert.deepEqual((await call(native.EXECUTE_PATH, qaCall(name, fenced(token)))).body, { text: PRIVATE_REFUSAL(name), failed: false, notRun: true }, name);
  }
  // The token finds the turn whatever chat key the call names (a wrong or missing chatKey misses nothing).
  for (const chatKey of ['qa-chat-2', null]) {
    assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('read_project_file', { chatKey, ...fenced(token) }))).body.notRun, true, String(chatKey));
  }
  assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false, 'nothing ran, nothing counted');
  assert.deepEqual(audits, ['read_project_file', 'drive_read_file', 'read_project_file', 'read_project_file'].map((tool) => ['tool.denied', 'qa-user', 'qa-user', { tool, reason: 'external-provider-diary' }]));
  // A public tool still runs on that route; another chat's or another user's call is not that turn's.
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('web_search', fenced(token)))).body, { text: 'QA web_search result', failed: false });
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('read_project_file', { chatKey: 'qa-chat-2' }))).body, { text: 'QA read_project_file result', failed: false });
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('read_project_file', { user: 'qa-other' }))).body, { text: 'QA read_project_file result', failed: false });
  // A grant handle named by a refused call is spent all the same, and its grant is never redeemed.
  let redeemed = 0;
  const granted = egressBridge({ chatWideApproved: async () => ({ ticket: 'qa-ticket', epoch: 1 }), redeemChatGrant: async () => { redeemed += 1; return null; } });
  const g = await granted.call(native.GRANT_PATH, { user: 'qa-user', chat: 'qa-chat-1', scope: 'qa-scope', binding: { qa: 1 }, exchangeKey: 'qa-x' });
  assert.equal(g.body.granted, true);
  const grant = { handle: g.body.handle, chat: 'qa-chat-1', scope: 'qa-scope', binding: { qa: 1 } };
  assert.equal((await granted.call(native.EXECUTE_PATH, qaCall('drive_read_file', { grant, ...fenced(token) }))).body.notRun, true);
  assert.deepEqual((await granted.call(native.EXECUTE_PATH, qaCall('drive_read_file', { grant, ...fenced(token) }))).body, { redeem: 'refused' });
  assert.equal(redeemed, 0);
});

test('bridged Diary and storage calls of a handed-off external row are refused at the core bridge (#443, #452 Rule 4)', async (t) => {
  const handed = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project: { routing: 'manual', provider: 'qa-external' }, deps: { getProvider: qaEgressProvider } });
  const f = prepared(handed);
  assert.ok(f);
  assert.equal(f.egress.routeCloud, false);
  const token = tokenOf(handed);
  const audits = [];
  const { call, calls } = egressBridge({ audit: (...a) => audits.push(a) });
  // A Diary tool never runs for an external row.
  const diary = (await call(native.EXECUTE_PATH, qaCall('diary_search', { args: '{"query":"QA"}', ...fenced(token) }))).body;
  assert.equal(diary.notRun, true);
  assert.match(diary.text, /^ERROR: diary_search is not available with QA External: Diary content is never sent to an external provider/);
  // Storage with no connection to check the Diary folder against is closed to an external row (fail closed).
  const storage = (await call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { args: '{"path":"/QA/notes.txt"}', ...fenced(token) }))).body;
  assert.equal(storage.notRun, true);
  assert.match(storage.text, /^ERROR: nc_webdav_read_file /);
  assert.equal(calls.some((c) => c[0] === 'execute'), false);
  assert.equal(audits.length, 2);
  // Not a cloud route: a private-data tool that is neither a Diary nor a storage tool runs, as in chat.cjs.
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('drive_read_file', fenced(token)))).body, { text: 'QA drive_read_file result', failed: false });
});

test('egress turn A keeps its record and refusals after local turn B of the same chat is handed off (#443 Finding 1)', async (t) => {
  // Turn A: an ungranted cloud route (egress) in qa-chat-1. Turn B: the local default row, same chat, started after A.
  const a = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project: { routing: 'auto', files: [{ name: 'qa-notes.txt', content: 'QA notes.' }] },
    deps: qaRoutingDeps('hybrid') });
  assert.deepEqual([prepared(a)?.egress?.routeCloud, prepared(a)?.egress?.hybridUngranted], [true, true]);
  const tokenA = tokenOf(a);
  const b = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer });
  assert.ok(prepared(b), 'B is handed off');
  assert.equal('egress' in prepared(b), false, 'B is not an egress turn');
  const tokenB = tokenOf(b);
  assert.ok(tokenA && tokenB && tokenA !== tokenB);
  // A's record survived B's handoff, unchanged.
  const recA = native.egressTurns.find('qa-user', tokenA);
  assert.ok(recA?.egress, "A's record survives B's handoff");
  assert.deepEqual([recA.egress.facts.routeCloud, recA.egress.facts.hybridUngranted], [true, true]);
  assert.equal(native.egressTurns.find('qa-user', tokenB)?.egress, null, 'B is noted as a turn of the chat, with no rules');
  // A, still running in rs, asks for a private tool and a Diary-folder storage read: both refused at the bridge.
  const audits = [];
  const { call, calls } = egressBridge({ audit: (...x) => audits.push(x) });
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('read_project_file', fenced(tokenA)))).body, { text: PRIVATE_REFUSAL('read_project_file'), failed: false, notRun: true });
  const dav = (await call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { args: '{"path":"/Diary/2026-12-01.md"}', ...fenced(tokenA) }))).body;
  assert.equal(dav.notRun, true);
  assert.match(dav.text, /^ERROR: nc_webdav_read_file /);
  assert.equal(calls.some((c) => c[0] === 'execute'), false, 'nothing of A ran');
  assert.equal(audits.length, 2);
  // B's own call, with B's token, runs: B's turn is local.
  assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('read_project_file', fenced(tokenB)))).body, { text: 'QA read_project_file result', failed: false });
});

test('a call of a chat with a live egress turn and a missing or unknown turnFence token is refused (#443 Finding 1)', async (t) => {
  const a = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project: { routing: 'manual', provider: 'qa-external' }, deps: { getProvider: qaEgressProvider } });
  const tokenA = tokenOf(a);
  assert.ok(native.egressTurns.find('qa-user', tokenA)?.egress);
  assert.equal(native.egressTurns.live('qa-user', 'qa-chat-1'), true);
  const audits = [];
  const { call, calls } = egressBridge({ audit: (...x) => audits.push(x) });
  const unknown = 'f'.repeat(32);
  // Even a public tool: with no turn noted for the call, no rule can be checked, so it runs nothing.
  for (const extra of [{}, fenced(unknown), { chatKey: null, ...fenced(unknown) }]) {
    const r = (await call(native.EXECUTE_PATH, qaCall('web_search', extra))).body;
    assert.equal(r.notRun, true, JSON.stringify(extra));
    assert.equal(r.text, native.egressTurnUnknown('web_search'));
  }
  assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false);
  assert.deepEqual(audits, [0, 1, 2].map(() => ['tool.denied', 'qa-user', 'qa-user', { tool: 'web_search', reason: 'external-provider-diary' }]));
  // Another user's call, and a chat with no live egress turn, are not refused for it; A's token is not another user's.
  assert.equal(native.egressTurns.find('qa-other', tokenA), null);
  assert.equal((await call(native.EXECUTE_PATH, qaCall('web_search', { user: 'qa-other' }))).body.text, 'QA web_search result');
  assert.equal((await call(native.EXECUTE_PATH, qaCall('web_search', { chatKey: 'qa-chat-none' }))).body.text, 'QA web_search result');
  // A handed-off turn with no token in that chat (a front not naming turn-fence) stays in Node: its calls could not be told apart.
  const plain = await runTurn(t, { frames: answer });
  const kept = await runTurn(t, { requested: true, caps: ['providers', 'egress-gate-v1'], frames: answer });
  assert.equal(prepared(kept), null);
  assert.deepEqual(stable(kept.events), stable(plain.events));
});

test('egress row needs the turn-fence cap: without it the turn stays in Node (#443 Finding 1)', async (t) => {
  for (const facts of [EGRESS_BASE, EGRESS_CLOUD]) {
    const both = { ...facts, providers: true, egressGate: true, turnFenceCap: true };
    assert.equal(native.egressRow(both), true);
    for (const turnFenceCap of [undefined, false, 'yes', 1]) {
      const t1 = { ...both, turnFenceCap };
      assert.equal(native.egressRow(t1), false, String(turnFenceCap));
      assert.equal(native.frontRow(t1), false);
      assert.equal(native.refusal(t1), 'provider');
    }
  }
  // Through handleChat: an external row and a cloud route, to a front naming both egress caps but not turn-fence.
  for (const [project, deps] of [[{ routing: 'manual', provider: 'qa-external' }, { getProvider: qaEgressProvider }], [{ routing: 'auto' }, qaRoutingDeps('cloud')]]) {
    const plain = await runTurn(t, { frames: answer, project, deps });
    assert.ok(plain.requests.length > 0);
    const kept = await runTurn(t, { requested: true, caps: ['providers', 'egress-gate-v1'], frames: answer, project, deps });
    assert.equal(prepared(kept), null, 'stays in Node');
    assert.deepEqual(stable(kept.events), stable(plain.events), 'exactly as without the request');
    const handed = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
    assert.match(tokenOf(handed) || '', /^[0-9a-f]{32}$/, 'handed off with its token');
  }
});

test('egress turns table: one record per turn token, never removed by another turn, bounded by TTL and size (#443 Finding 1)', async (t) => {
  let clock = 1000;
  const table = native.createEgressTurns({ now: () => clock, max: 3, ttlMs: 100 });
  const entry = { provider: { id: 'qa-external', label: 'QA External', baseUrl: 'https://qa-external.invalid/v1', external: true, apiKey: 'qa-secret' },
    facts: { routeCloud: false, hybridUngranted: false, privateStripped: false, privateTools: ['read_project_file'], publicTools: [] } };
  const tok = (c) => c.repeat(32);
  assert.equal(table.note('qa-user', 'qa-chat-1', tok('a'), entry), true);
  const found = table.find('qa-user', tok('a'));
  assert.equal(JSON.stringify(found).includes('qa-secret'), false, 'the key is never kept');
  assert.deepEqual(found.egress.provider, { id: 'qa-external', kind: null, external: true, baseUrl: 'https://qa-external.invalid/v1', label: 'QA External' });
  assert.equal(found.chat, 'qa-chat-1');
  assert.equal(table.find('qa-other', tok('a')), null, 'another user');
  assert.equal(table.find('qa-user', tok('b')), null);
  assert.equal(table.live('qa-user', 'qa-chat-1'), true);
  assert.equal(table.live('qa-user', 'qa-chat-2'), false);
  assert.equal(table.live('qa-other', 'qa-chat-1'), false);
  // An egress turn needs a user, a chat and a token; a token already noted is never replaced.
  for (const [user, chat, token] of [['', 'qa-chat-1', tok('c')], ['qa-user', null, tok('c')], ['qa-user', 'qa-chat-1', null], ['qa-user', 'qa-chat-1', 'not-a-token']]) {
    assert.equal(table.note(user, chat, token, entry), false, JSON.stringify([user, chat, token]));
  }
  assert.equal(table.note('qa-user', 'qa-chat-1', tok('a'), null), false, 'never overwrites another turn');
  assert.equal(table.note('qa-user', 'qa-chat-1', tok('a'), entry), false);
  assert.ok(table.find('qa-user', tok('a')).egress);
  // A newer turn of the chat (local: no entry) is noted beside it; the older record stays.
  assert.equal(table.note('qa-user', 'qa-chat-1', tok('b'), null), true);
  assert.equal(table.find('qa-user', tok('b')).egress, null);
  assert.ok(table.find('qa-user', tok('a')).egress, 'the older egress turn keeps its record');
  // A non-egress turn of a chat with no live egress record needs no record; with one, it needs a token.
  assert.equal(table.note('qa-user', 'qa-chat-2', null, null), true);
  assert.equal(table.note('qa-user', 'qa-chat-2', tok('d'), null), true);
  assert.equal(table.find('qa-user', tok('d')), null, 'not kept: nothing to tell apart');
  assert.equal(table.note('qa-user', 'qa-chat-1', null, null), false, 'stays in Node');
  // Full of live entries: the next turn is not noted (it stays in Node).
  assert.equal(table.note('qa-user', 'qa-chat-3', tok('e'), entry), true);
  assert.equal(table.size, 3);
  assert.equal(table.note('qa-user', 'qa-chat-4', tok('f'), entry), false);
  assert.equal(table.find('qa-user', tok('f')), null);
  // Only the TTL lets them go; then room is made again.
  clock += 101;
  assert.equal(table.find('qa-user', tok('a')), null);
  assert.equal(table.live('qa-user', 'qa-chat-1'), false);
  assert.equal(table.note('qa-user', 'qa-chat-4', tok('f'), entry), true);
  assert.equal(table.size, 1);
  // Through handleChat: an egress turn chat.cjs cannot note stays in Node, exactly as without the request.
  const project = { routing: 'manual', provider: 'qa-external' };
  const deps = { getProvider: qaEgressProvider };
  const plain = await runTurn(t, { frames: answer, project, deps });
  const note = native.egressTurns.note;
  native.egressTurns.note = (user, chatKey, token, e) => (e ? false : note(user, chatKey, token, e));
  t.after(() => { native.egressTurns.note = note; });
  const kept = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
  native.egressTurns.note = note;
  assert.equal(prepared(kept), null);
  assert.deepEqual(stable(kept.events), stable(plain.events));
});

test('manual pick of the routing-cloud row is not handed off (#922 F2)', async (t) => {
  const both = { ...EGRESS_BASE, providers: true, egressGate: true, turnFenceCap: true };
  assert.equal(native.egressRow(both), true);
  // The row the account routes to the cloud, picked by hand (no route target): stays here as a plain external row.
  for (const routingCloudRow of [true, undefined, 'no', 0]) {
    const t1 = { ...both, routingCloudRow };
    assert.equal(native.egressRow(t1), false, String(routingCloudRow));
    assert.equal(native.frontRow(t1), false);
    assert.equal(native.refusal(t1), 'provider');
  }
  // A cloud route to that row is still the front's.
  assert.equal(native.egressRow({ ...EGRESS_CLOUD, providers: true, egressGate: true, turnFenceCap: true, routingCloudRow: true }), true);

  // Through handleChat: a manual chat on the external row the account's routing setting names for the cloud.
  const routing = (providerId, settings) => ({ getProvider: qaEgressProvider,
    routingModes: { enabled: () => false, settings: settings || (() => ({ mode: 'hybrid', whenSensitive: 'local', cloud: { providerId, fast: 'qa-cloud-fast', smart: 'qa-cloud-smart', code: '' } })) } });
  const project = { routing: 'manual', provider: 'qa-external' };
  for (const deps of [routing('qa-external'), routing('', () => { throw Error('QA unreadable routing setting'); })]) {
    const plain = await runTurn(t, { frames: answer, project, deps });
    assert.ok(plain.requests.length > 0);
    const kept = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
    assert.equal(prepared(kept), null, 'not handed off');
    assert.deepEqual(stable(kept.events), stable(plain.events), 'exactly as without the request');
  }
  // Another row routed to the cloud, or none: the manual external row hands off as before.
  for (const deps of [routing('qa-cloud'), routing('')]) {
    const handed = await runTurn(t, { requested: true, caps: EGRESS_CAPS, frames: answer, project, deps });
    assert.equal(handed.requests.length, 0);
    assert.equal(prepared(handed)?.provider.id, 'qa-external');
  }
});

test('#3546: /internal/chat/native/title-save awaits async chatTitles.saveAsync before answering 204', async () => {
  let persisted = false;
  const { call } = bridge({
    chatTitles: {
      save: () => true,
      saveAsync: async () => {
        await new Promise((resolve) => setTimeout(resolve, 40));
        persisted = true;
        return true;
      },
      autoNamed: () => true,
    },
  });
  const res = await call(`${native.NATIVE_PREFIX}title-save`, {
    user: 'qa-user', listId: 'p1', chatId: 'c1', title: 'QA Title', firstMessage: 'QA hi',
  });
  assert.equal(res.status, 204);
  assert.equal(persisted, true, '204 must wait for async title persistence');
});

// ── noevia#4217: plain custom rows get per-call Diary rules at the tool bridge ──────────────────────────────────────
const PLAIN_4217_CAPS = ['providers', 'turn-fence'];
const QA_PLAIN_ROWS = {
  'qa-custom': { id: 'qa-custom', label: 'QA Custom', baseUrl: 'https://qa-custom.invalid/v1' },
  'qa-custom-loop': { id: 'qa-custom-loop', label: 'QA Custom Loop', baseUrl: 'http://127.0.0.1:11434/v1' },
  'machine:qa-box': { id: 'machine:qa-box', label: 'QA Box', baseUrl: 'http://qa-box.invalid:8080/v1', machine: { id: 'qa-box', name: 'QA Box' } },
};
const qaPlainProvider = (id) => structuredClone(QA_PLAIN_ROWS[id] || { id: 'default', baseUrl: 'http://qa-engine.invalid', label: 'QA engine' });
const QA_PLAIN_STORAGE = { kind: 'nextcloud', corpusRoot: 'Diary', baseUrl: 'https://nc.example/remote.php/dav/files/qa-user' };

test('noevia#4217: plain custom row hands off only with providers + turn-fence, noted with its Diary view', async (t) => {
  const base = { diary: false, compactOnly: false, providerId: 'qa-custom', defaultProviderId: 'default',
    machine: false, external: false, chatgpt: false, routeTarget: false, authorized: true, attachedImages: 0,
    retrievedImages: false, messages: [{ role: 'user', content: 'x' }], provenance: false, framingReasoner: false,
    narrowed: false, gate: false, supervision: false, injected: false, pageSave: false };
  // diaryExternal no longer blocks a plain custom row; turnFenceCap is required so the bridge can key per-call rules.
  for (const diaryExternal of [true, false, undefined, null]) {
    const ok = { ...base, providers: true, turnFenceCap: true, diaryExternal };
    assert.equal(native.plainProviderRow(ok), true, `diaryExternal=${String(diaryExternal)}`);
    assert.equal(native.refusal(ok), null, `diaryExternal=${String(diaryExternal)}`);
  }
  for (const turnFenceCap of [undefined, false, 'yes', 1]) {
    const bad = { ...base, providers: true, turnFenceCap, diaryExternal: true };
    assert.equal(native.plainProviderRow(bad), false, `turnFenceCap=${String(turnFenceCap)}`);
    assert.equal(native.refusal(bad), 'provider', `turnFenceCap=${String(turnFenceCap)}`);
  }
  // Through handleChat: both remote and loopback custom rows stay in Node without both caps, and hand off with both.
  for (const [id, chatId] of [['qa-custom', 'qa-chat-4217-remote'], ['qa-custom-loop', 'qa-chat-4217-loop']]) {
    const project = { routing: 'manual', provider: id };
    const deps = { getProvider: qaPlainProvider };
    const plain = await runTurn(t, { frames: answer, project, deps, body: { chatId } });
    assert.ok(plain.requests.length > 0, id);
    for (const caps of [['providers'], ['turn-fence']]) {
      const kept = await runTurn(t, { requested: true, caps, frames: answer, project, deps, body: { chatId } });
      assert.equal(prepared(kept), null, `${id} caps=${caps.join(',')}`);
      assert.deepEqual(stable(kept.events), stable(plain.events), `${id} caps=${caps.join(',')}`);
    }
    const handed = await runTurn(t, { requested: true, caps: PLAIN_4217_CAPS, frames: answer, project, deps, body: { chatId } });
    assert.equal(handed.requests.length, 0, id);
    const f = prepared(handed);
    assert.ok(f, `${id} should hand off`);
    assert.equal(f.provider.id, id);
    assert.equal('egress' in f, false, `${id} stays a plain provider frame`);
    assert.equal(f.managerEnabled, false);
    assert.equal(f.modelLease, false);
    assert.equal(f.chat.title.enabled, false);
    const token = tokenOf(handed);
    assert.match(token || '', /^[0-9a-f]{32}$/, `${id} carries turnFence token`);
    const noted = native.egressTurns.find('qa-user', token);
    assert.ok(noted?.egress, `${id} must be noted in egressTurns`);
    assert.equal(noted.egress.provider.external, true, `${id} Diary view must be external`);
  }
});

test('noevia#4217: tool bridge enforces per-call Diary rules on plain custom rows', async (t) => {
  for (const [id, label, chatId] of [
    ['qa-custom', 'QA Custom', 'qa-chat-4217-bridge-remote'],
    ['qa-custom-loop', 'QA Custom Loop', 'qa-chat-4217-bridge-loop'],
  ]) {
    const handed = await runTurn(t, { requested: true, caps: PLAIN_4217_CAPS, frames: answer,
      project: { routing: 'manual', provider: id }, deps: { getProvider: qaPlainProvider }, body: { chatId } });
    assert.ok(prepared(handed), `${id} handed off`);
    const token = tokenOf(handed);
    const audits = [];
    const { call, calls } = egressBridge({ egressStorage: () => QA_PLAIN_STORAGE, audit: (...a) => audits.push(a) });
    // Diary tool called by name -> refused fail-closed, never runs.
    const diary = (await call(native.EXECUTE_PATH, qaCall('diary_search', { chatKey: chatId, args: '{"query":"QA"}', ...fenced(token, chatId) }))).body;
    assert.equal(diary.notRun, true, id);
    assert.match(diary.text, new RegExp(`^ERROR: diary_search is not available with ${label}: Diary content is never sent to an external provider`));
    // Storage tool targeting Diary folder -> refused fail-closed, never runs.
    const davDiary = (await call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: chatId, args: '{"path":"/Diary/2026-12-01.md"}', ...fenced(token, chatId) }))).body;
    assert.equal(davDiary.notRun, true, id);
    assert.match(davDiary.text, /^ERROR: nc_webdav_read_file /);
    assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false, `${id}: refused calls never run`);
    assert.deepEqual(audits, ['diary_search', 'nc_webdav_read_file'].map((tool) => ['tool.denied', 'qa-user', 'qa-user', { tool, reason: 'external-provider-diary' }]));
    // Missing or unknown token in a chat with a live plain custom row -> refused outright.
    for (const extra of [{ chatKey: chatId }, { chatKey: chatId, ...fenced('f'.repeat(32), chatId) }]) {
      const unk = (await call(native.EXECUTE_PATH, qaCall('web_search', extra))).body;
      assert.equal(unk.notRun, true, `${id} missing/unknown token`);
      assert.equal(unk.text, native.egressTurnUnknown('web_search'));
    }
    // Ordinary non-Diary tool and non-Diary storage path -> allowed.
    assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: chatId, args: '{"path":"/Notes/hello.txt"}', ...fenced(token, chatId) }))).body,
      { text: 'QA nc_webdav_read_file result', failed: false });
    assert.deepEqual((await call(native.EXECUTE_PATH, qaCall('web_search', { chatKey: chatId, ...fenced(token, chatId) }))).body,
      { text: 'QA web_search result', failed: false });
    // No storage connection -> storage tool fails closed (cannot determine Diary folder).
    const noStorage = egressBridge({ egressStorage: () => null });
    const closed = (await noStorage.call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: chatId, args: '{"path":"/Notes/hello.txt"}', ...fenced(token, chatId) }))).body;
    assert.equal(closed.notRun, true, `${id}: no storage closes storage tools`);
    assert.equal(noStorage.calls.some((c) => c[0] === 'execute'), false);
  }
  // Defence in depth: even a raw plain custom row noted with external:false is read through diaryRowView at the bridge.
  const rawTable = native.createEgressTurns();
  const rawTok = require('./turn-fence.cjs').start('qa-user', 'qa-chat-4217-raw');
  assert.equal(rawTable.note('qa-user', 'qa-chat-4217-raw', rawTok, { provider: { id: 'qa-custom-loop', label: 'QA Custom Loop', baseUrl: 'http://127.0.0.1:11434/v1', external: false }, facts: {} }), true);
  const rawBridge = egressBridge({ egressTurns: rawTable, egressStorage: () => QA_PLAIN_STORAGE });
  const rawDiary = (await rawBridge.call(native.EXECUTE_PATH, qaCall('diary_search', { chatKey: 'qa-chat-4217-raw', ...fenced(rawTok, 'qa-chat-4217-raw') }))).body;
  assert.equal(rawDiary.notRun, true);
  assert.match(rawDiary.text, /^ERROR: diary_search is not available with QA Custom Loop/);
  const rawDav = (await rawBridge.call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: 'qa-chat-4217-raw', args: '{"path":"/Diary/entry.md"}', ...fenced(rawTok, 'qa-chat-4217-raw') }))).body;
  assert.equal(rawDav.notRun, true);
  assert.match(rawDav.text, /^ERROR: nc_webdav_read_file /);
  assert.equal((await rawBridge.call(native.EXECUTE_PATH, qaCall('web_search', { chatKey: 'qa-chat-4217-raw', ...fenced(rawTok, 'qa-chat-4217-raw') }))).body.text, 'QA web_search result');
  assert.equal(rawBridge.calls.filter((c) => c[0] === 'execute').length, 1);
});

test('noevia#4217: plain custom row fails closed on provider-egress WASM fault', async (t) => {
  const chatId = 'qa-chat-4217-fault';
  const handed = await runTurn(t, { requested: true, caps: PLAIN_4217_CAPS, frames: answer,
    project: { routing: 'manual', provider: 'qa-custom' }, deps: { getProvider: qaPlainProvider }, body: { chatId } });
  assert.ok(prepared(handed));
  const token = tokenOf(handed);
  const wasm = require('./dav-parse-wasm.cjs');
  const pe = require('./provider-egress.cjs');
  // Part A: dav-parse.wasm fault inside provider-egress.
  const origExt = wasm.providerEgressExternal;
  const origTool = wasm.providerEgressToolRefusal;
  t.after(() => { wasm.providerEgressExternal = origExt; wasm.providerEgressToolRefusal = origTool; });
  wasm.providerEgressExternal = () => { throw new wasm.DavParseError('QA synthetic fault', 'trap'); };
  wasm.providerEgressToolRefusal = () => { throw new wasm.DavParseError('QA synthetic fault', 'trap'); };
  const audits = [];
  const { call, calls } = egressBridge({ egressStorage: () => QA_PLAIN_STORAGE, audit: (...a) => audits.push(a) });
  for (const [name, args] of [['diary_search', '{"query":"QA"}'], ['nc_webdav_read_file', '{"path":"/Notes/hello.txt"}']]) {
    const r = (await call(native.EXECUTE_PATH, qaCall(name, { chatKey: chatId, args, ...fenced(token, chatId) }))).body;
    assert.equal(r.notRun, true, `wasm fault refuses ${name}`);
  }
  assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false);
  assert.equal(audits.length, 2);
  // Part B: evaluateToolCall itself throws -> even an ordinary tool fails closed.
  const origEval = pe.evaluateToolCall;
  t.after(() => { pe.evaluateToolCall = origEval; });
  pe.evaluateToolCall = () => { throw new Error('QA synthetic evaluator crash'); };
  for (const name of ['diary_search', 'nc_webdav_read_file', 'web_search']) {
    const r = (await call(native.EXECUTE_PATH, qaCall(name, { chatKey: chatId, ...fenced(token, chatId) }))).body;
    assert.equal(r.notRun, true, `evaluator throw refuses ${name}`);
    assert.match(r.text, /^ERROR: .*could not be checked against the external-provider rules/);
  }
  assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false);
  assert.equal(audits.length, 5);
});

test('noevia#4217: built-in router and Inference machine rows stay local and unaffected', async (t) => {
  // Built-in router: handed off with no egress entry; Diary, storage and ordinary tools run unaffected.
  const routerChat = 'qa-chat-4217-router';
  const routerTurn = await runTurn(t, { requested: true, caps: PLAIN_4217_CAPS, frames: answer, body: { chatId: routerChat } });
  const rf = prepared(routerTurn);
  assert.ok(rf);
  assert.equal(rf.provider.id, 'default');
  assert.equal('egress' in rf, false);
  const routerTok = tokenOf(routerTurn);
  if (routerTok) assert.equal(native.egressTurns.find('qa-user', routerTok), null);
  assert.equal(native.egressTurns.live('qa-user', routerChat), false);
  const { call } = egressBridge({ egressStorage: () => QA_PLAIN_STORAGE });
  for (const name of ['diary_search', 'nc_webdav_read_file', 'web_search']) {
    const extra = routerTok ? { chatKey: routerChat, ...fenced(routerTok, routerChat) } : { chatKey: routerChat };
    assert.deepEqual((await call(native.EXECUTE_PATH, qaCall(name, extra))).body, { text: `QA ${name} result`, failed: false });
  }
  // Inference machine: never a plain row, stays in Node and never enters egressTurns.
  const machineChat = 'qa-chat-4217-machine';
  const machineFacts = { diary: false, compactOnly: false, providerId: 'machine:qa-box', defaultProviderId: 'default',
    machine: true, external: false, chatgpt: false, routeTarget: false, authorized: false, attachedImages: 0,
    retrievedImages: false, messages: [{ role: 'user', content: 'x' }], provenance: false, framingReasoner: false,
    narrowed: false, gate: false, supervision: false, injected: false, pageSave: false, providers: true, turnFenceCap: true };
  assert.equal(native.plainProviderRow(machineFacts), false);
  assert.equal(native.frontRow(machineFacts), false);
  assert.equal(native.refusal(machineFacts), 'provider');
  const machineTurn = await runTurn(t, { requested: true, caps: PLAIN_4217_CAPS, frames: answer,
    project: { routing: 'manual', provider: 'machine:qa-box' }, deps: { getProvider: qaPlainProvider }, body: { chatId: machineChat } });
  assert.equal(prepared(machineTurn), null);
  assert.equal(native.egressTurns.live('qa-user', machineChat), false);
});

test('noevia#4217: NOEVIA_RUST_CHAT_PROVIDERS defaults to OFF in Rust config', () => {
  const chatNativeRs = fs.readFileSync(path.join(__dirname, '..', '..', 'rs', 'bins', 'noevia-server', 'src', 'chat_native.rs'), 'utf8');
  const block = chatNativeRs.match(/pub enum ChatProviders \{[\s\S]*?\}/);
  assert.ok(block, 'ChatProviders enum present');
  assert.match(block[0], /#\[default\]\s*Off/);
});

test('noevia#4217 r2: body.egress === true fails closed after egressTurns wipe/TTL expiry even while turn fence is open', async () => {
  const turnFence = require('./turn-fence.cjs');
  const chatId = 'qa-chat-4217-restart';
  const liveTok = turnFence.start('qa-user', chatId);
  // Case 1: Core restart wiped in-memory egressTurns while turnFence stays open.
  const wipedTable = native.createEgressTurns();
  const audits = [];
  const { call, calls } = egressBridge({ egressTurns: wipedTable, egressStorage: () => QA_PLAIN_STORAGE, audit: (...a) => audits.push(a) });
  for (const [name, args] of [
    ['nc_webdav_read_file', '{"path":"/Diary/2026-12-01.md"}'],
    ['diary_search', '{"query":"QA"}'],
    ['web_search', '{}'],
  ]) {
    const r = (await call(native.EXECUTE_PATH, qaCall(name, { chatKey: chatId, args, egress: true, ...fenced(liveTok, chatId) }))).body;
    assert.equal(r.notRun, true, `wiped egressTurns must refuse ${name}`);
    assert.equal(r.text, native.egressTurnUnknown(name));
  }
  assert.equal(calls.some((c) => c[0] === 'execute' || c[0] === 'recordToolUse'), false);
  assert.equal(audits.length, 3);
  // Missing turnFence with egress: true also fails closed.
  const noFence = (await call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: chatId, args: '{"path":"/Diary/2026-12-01.md"}', egress: true }))).body;
  assert.equal(noFence.notRun, true);
  assert.equal(noFence.text, native.egressTurnUnknown('nc_webdav_read_file'));
  // Case 2: TTL expired (>24h) while turnFence stays open.
  let clock = 1000;
  const expiringTable = native.createEgressTurns({ now: () => clock, ttlMs: 100 });
  const expChat = 'qa-chat-4217-expired';
  const expTok = turnFence.start('qa-user', expChat);
  assert.equal(expiringTable.note('qa-user', expChat, expTok, { provider: { id: 'qa-custom', label: 'QA Custom', baseUrl: 'https://qa-custom.invalid/v1', external: true }, facts: {} }), true);
  clock += 101;
  const expBridge = egressBridge({ egressTurns: expiringTable, egressStorage: () => QA_PLAIN_STORAGE });
  const expRes = (await expBridge.call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: expChat, args: '{"path":"/Diary/2026-12-01.md"}', egress: true, ...fenced(expTok, expChat) }))).body;
  assert.equal(expRes.notRun, true);
  assert.equal(expRes.text, native.egressTurnUnknown('nc_webdav_read_file'));
  assert.equal(expBridge.calls.some((c) => c[0] === 'execute'), false);
  // Case 3: egress: true with a local (egress: null) record under that token also fails closed.
  const mismatchTable = native.createEgressTurns();
  const misChat = 'qa-chat-4217-mismatch';
  const misTok = turnFence.start('qa-user', misChat);
  // Force a live egress record in another chat turn so note() stores the null entry under misTok.
  const priorTok = turnFence.start('qa-user', misChat);
  assert.equal(mismatchTable.note('qa-user', misChat, priorTok, { provider: { id: 'qa-custom', external: true }, facts: {} }), true);
  assert.equal(mismatchTable.note('qa-user', misChat, misTok, null), true);
  const misBridge = egressBridge({ egressTurns: mismatchTable, egressStorage: () => QA_PLAIN_STORAGE });
  const misRes = (await misBridge.call(native.EXECUTE_PATH, qaCall('nc_webdav_read_file', { chatKey: misChat, args: '{"path":"/Diary/2026-12-01.md"}', egress: true, ...fenced(misTok, misChat) }))).body;
  assert.equal(misRes.notRun, true);
  assert.equal(misRes.text, native.egressTurnUnknown('nc_webdav_read_file'));
  assert.equal(misBridge.calls.some((c) => c[0] === 'execute'), false);
});

test('noevia#4217 r2: egressCallRefusal fails closed for null or non-object entry.provider', () => {
  for (const badProvider of [null, undefined, 'custom', 42, false, []]) {
    const entry = { provider: badProvider, facts: {} };
    const diary = native.egressCallRefusal(entry, 'diary_search', '{}', QA_PLAIN_STORAGE);
    assert.match(diary, /^ERROR: diary_search is not available/, `badProvider=${JSON.stringify(badProvider)}`);
    const dav = native.egressCallRefusal(entry, 'nc_webdav_read_file', '{"path":"/Diary/2026-12-01.md"}', QA_PLAIN_STORAGE);
    assert.match(dav, /^ERROR: nc_webdav_read_file /, `badProvider=${JSON.stringify(badProvider)}`);
  }
  // Missing facts object does not throw and still refuses Diary/storage calls.
  assert.match(native.egressCallRefusal({ provider: null }, 'diary_search', '{}', QA_PLAIN_STORAGE), /^ERROR: diary_search is not available/);
});
