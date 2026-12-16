'use strict';
// Needs dav-parse.wasm: provider egress is Rust-only since #1071. Skipped without it unless DAV_PARSE_WASM_REQUIRED=1.
if (!require('node:fs').existsSync(process.env.DAV_PARSE_WASM || require('./dav-parse-wasm.cjs').DEFAULT_WASM) && process.env.DAV_PARSE_WASM_REQUIRED !== '1') {
  require('node:test').test('needs dav-parse.wasm (not built)', { skip: 'dav-parse.wasm not built' }, () => {});
  return;
}
// A service token's turn (an automation's scoped token) the front relays here: the front marks it with
// rust-chat-turn.cjs SERVICE_HEADER and this turn offers no Diary tool, even for an account whose own Diary is on.
// Only the front can set the marker: it is read behind the per-start secret and always removed. Synthetic; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { EventEmitter } = require('node:events');
const { createChatHandler } = require('./chat.cjs');
const { createToolExchange } = require('./tool-exchange.cjs');
const { createVisionProbe } = require('./vision.cjs');
const turn = require('./rust-chat-turn.cjs');

const SECRET = 'synthetic-front-secret-0123456789abcdef';

function relayed({ marker } = {}) {
  const headers = { 'x-noevia-store-token': SECRET, [turn.USER_HEADER]: 'synthetic-user' };
  if (marker !== undefined) headers[turn.SERVICE_HEADER] = marker;
  const req = { method: 'POST', url: turn.TURN_PATH, socket: { remoteAddress: '127.0.0.1' }, headers };
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: () => {} }).accept(req, {}), 'turn');
  return req;
}

test('the marker is read with the relay behind the secret, removed, and only the value 1 counts', () => {
  const on = relayed({ marker: '1' });
  assert.equal(on.headers[turn.SERVICE_HEADER], undefined);
  assert.equal(turn.relayedService(on), true);
  assert.equal(turn.relayedService(relayed()), false);
  for (const v of ['0', 'true', 'yes', '']) assert.equal(turn.relayedService(relayed({ marker: v })), false, v);
  // A request that is not a relayed turn (a client's own header) is never a service turn.
  assert.equal(turn.relayedService({ headers: { [turn.SERVICE_HEADER]: '1' } }), false);
  assert.equal(turn.relayedService(null), false);
});

test('a client cannot set the marker: without the per-start secret the turn path is a 404', () => {
  const req = { method: 'POST', url: turn.TURN_PATH, socket: { remoteAddress: '127.0.0.1' }, headers: { [turn.USER_HEADER]: 'synthetic-user', [turn.SERVICE_HEADER]: '1' } };
  const answers = [];
  assert.equal(turn.createTurnBridge({ secret: SECRET, json: (_r, status) => answers.push(status) }).accept(req, {}), 'done');
  assert.deepEqual(answers, [404]);
  assert.equal(turn.relayedService(req), false);
});

async function offered(t, req, diaryOn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'noevia-service-turn-')); t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  // L38 F8: personal boxes come from a project list, a turn pick or a saved opt-in, not from a connected Drive or the message's
  // wording. This test is about what happens once the box is on offer, so this person has opted in.
  fs.writeFileSync(path.join(dir, 'account-preferences.json'), JSON.stringify({ tools: { personal: ['gdrive', 'diary', 'storage-files', 'nextcloud-files', 'nextcloud-notes', 'nextcloud-calendar', 'nextcloud-mail'] } }));
  const selections = [], replies = [];
  const fetch = async () => ({ ok: false, status: 500, json: async () => ({}), text: async () => '', body: null });
  const res = new EventEmitter(); res.writeHead = () => {}; res.write = (c) => { replies.push(String(c)); }; res.end = () => { res.emit('finish'); };
  const { handleChat } = createChatHandler({
    modelManager: { enabled: true, health: async () => ({ ok: true, body: { all_models_loaded: [] } }) },
    reasoningEffort: require('./reasoning-effort.cjs'), authService: { audit() {}, diaryEnabled: () => diaryOn },
    crypto: require('node:crypto'), path, fs, fetch, HISTORY_CAP: 20, DEFAULT_PROVIDER_ID: 'default', createToolExchange,
    currentWorkspace: () => ({ userId: 'synthetic-user', dir, assetDir: () => '/synthetic-only' }),
    getProject: () => null, skillsIndexFor: () => [], getProvider: () => ({ id: 'default', label: 'Local', baseUrl: 'http://fixture.invalid' }),
    providerHeaders: () => ({}), autoRoles: () => null, visionDescriptions: new Map(), visionProbe: createVisionProbe({ fetchImpl: fetch }),
    chatSkillRouter: { select: async () => ({ loaded: [] }) }, oauthServerIds: () => new Set(), accountReady: () => false,
    chatToolRouter: { select: async (ids) => ({ ids, routed: false }) }, DEFAULT_TOOLBOXES: ['diary', 'web-search'], CONNECTOR_BOXES: new Set(), connectedBoxes: () => [],
    toolPolicy: { mode: () => 'allow' },
    requestScope: { getStore: () => ({ authn: { user: { id: 'synthetic-user', role: 'admin' } }, workspace: { userId: 'synthetic-user' } }) },
    resolveTools: (selection) => { selections.push(JSON.stringify(selection)); return { tools: [], dropped: [] }; }, isWriteTool: () => false,
    rag: { filesContext: async () => null }, prefill: { recordSample() {} }, reduceToolResult: (r) => ({ text: String(r) }), diaryExtras: require('./diary-extras.cjs'),
    DIARY_BASE: 'http://fixture.invalid', TOOL_RESULT_CAP: 8000, saveChats() {}, endpointApproved: () => true, diaryHeaders: () => ({}),
    lastLoadedModel: () => 'synthetic-loaded', classifyFastOrSmart: async () => 'fast', servedCatalogue: async () => [{ name: 'synthetic-loaded' }],
    modelsInstalled: async () => [{ name: 'synthetic-loaded' }], missingRoles: () => [], staleRolesError: () => null,
    allToolboxes: () => [{ id: 'diary' }, { id: 'web-search' }], grantContext: async (raw) => require('../tests/server/chat-grant-fixture.cjs').context(raw, { holder: { kind: 'absent' } }),
    chatWideApproved: () => false, awaitApproval: async () => 'deny', recordUsage() {}, recordToolUse() {}, executeToolCall: async () => '',
    json: (_res, status, payload) => { replies.push(JSON.stringify({ status, payload })); },
  });
  await handleChat(req, res, { chatId: 'fixture-chat', message: 'hello', history: [], webMode: 'on' });
  return { selections, text: replies.join('') };
}

test('a service token\'s relayed turn offers no Diary box although the account\'s Diary is on; an ordinary turn still does', async (t) => {
  const ordinary = await offered(t, relayed(), true);
  assert.ok(ordinary.selections.length > 0, 'the harness reaches tool selection: ' + ordinary.text.slice(0, 300));
  assert.ok(ordinary.selections.every((s) => s.includes('diary')), ordinary.selections.join('\n'));
  const service = await offered(t, relayed({ marker: '1' }), true);
  assert.ok(service.selections.length > 0, service.text.slice(0, 300));
  assert.ok(service.selections.every((s) => !s.includes('diary') && s.includes('web')), service.selections.join('\n'));
  // The marker changes nothing for a turn whose account has the Diary off.
  const off = await offered(t, relayed({ marker: '1' }), false);
  assert.ok(off.selections.every((s) => !s.includes('diary')));
});

test('a deferred service turn keeps the relay identity; nothing else borrows it (member only, same user, marked relay only)', () => {
  const identity = { user: { id: 'synthetic-user', role: 'member' }, device: { id: 'service' } };
  assert.equal(turn.relayedServiceAuthn(relayed({ marker: '1' }), identity), identity);
  // Not marked, not a relay, no identity, another user, or an admin: no identity is lent.
  assert.equal(turn.relayedServiceAuthn(relayed(), identity), null);
  assert.equal(turn.relayedServiceAuthn({ headers: { [turn.SERVICE_HEADER]: '1' } }, identity), null);
  assert.equal(turn.relayedServiceAuthn(relayed({ marker: '1' }), null), null);
  assert.equal(turn.relayedServiceAuthn(relayed({ marker: '1' }), { ...identity, user: { id: 'other', role: 'member' } }), null);
  assert.equal(turn.relayedServiceAuthn(relayed({ marker: '1' }), { ...identity, user: { id: 'synthetic-user', role: 'admin' } }), null);
});

test('index.cjs re-uses that identity at the route gate (a deferred service turn was a 401, PB67)', () => {
  const src = require('node:fs').readFileSync(require('node:path').join(__dirname, 'index.cjs'), 'utf8');
  assert.match(src, /requestAuth\.authenticate\(req\) \|\| require\('\.\/rust-chat-turn\.cjs'\)\.relayedServiceAuthn\(req, requestScope\.getStore\(\)\?\.authn\)/);
});
