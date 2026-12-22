// Settings > Agent: the status reading (GET /api/agent/status, schemaVersion 1, counts only) is validated once and nothing is invented from a bad body.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const vm = require('node:vm');
const fs = require('node:fs');
const ts = require('typescript');

function load(apiFetch) {
  const file = path.join(__dirname, '../../src/v2/data/agent-status.ts');
  const code = ts.transpileModule(fs.readFileSync(file, 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  vm.runInNewContext(code, { exports, require: (m) => { if (m === '../../shared/api') return { apiFetch }; throw new Error('unexpected import ' + m); }, Date, Number, Array, Object, JSON });
  return exports;
}
const GOOD = {
  schemaVersion: 1, service: 'x', state: 'idle', lastTickUtc: '2026-12-11T23:32:11Z', lastTickOutcome: 'user_recent_activity', tickCount: 8,
  queue: { source: 'gate_status', waiting: 2, userWaiting: 1, running: 1, swapping: false, etaS: 5 },
  counts: { activeItems: 2, shortTermMemories: 0, longTermMemories: 5, verifiedMethods: 5, toolsBuilt: 7, diaryLaneEnabled: false, diaryProfileEntries: 0 },
  recentActions: [{ tsUtcMs: 1797030824498, kind: 'wake_skipped', reasonCode: 'slot_busy', ok: true }, { tsUtcMs: 1797030884527, kind: 'error', reasonCode: 'llm_call_failed', ok: false }],
};
const res = (status, body) => async () => ({ status, ok: status >= 200 && status < 300, json: async () => body });

test('a good body reads as a status; newest action first; unknown fields are dropped', () => {
  const { parseAgentStatus } = load(null);
  const s = parseAgentStatus({ ...GOOD, secretText: 'free text' });
  assert.equal(s.state, 'idle');
  assert.equal(s.tickCount, 8);
  assert.equal(s.lastTickMs, Date.parse('2026-12-11T23:32:11Z'));
  assert.deepEqual(JSON.parse(JSON.stringify(s.queue)), { waiting: 2, userWaiting: 1, running: 1, swapping: false, etaS: 5 });
  assert.equal(s.counts.toolsBuilt, 7);
  assert.equal(s.recent[0].kind, 'error');
  assert.equal(s.recent[0].ok, false);
  assert.ok(!('secretText' in s));
});

test('another schema version is unsupported; a non-status is null', () => {
  const { parseAgentStatus } = load(null);
  assert.equal(parseAgentStatus({ ...GOOD, schemaVersion: 2 }), 'unsupported');
  assert.equal(parseAgentStatus({ state: 'idle' }), null);
  assert.equal(parseAgentStatus(null), null);
  assert.equal(parseAgentStatus('x'), null);
  assert.equal(parseAgentStatus({ ...GOOD, state: 'Not A Code!' }), null);
});

test('bad parts are left out, not guessed', () => {
  const { parseAgentStatus } = load(null);
  const s = parseAgentStatus({ ...GOOD, queue: { waiting: -1 }, counts: { activeItems: 'x' }, tickCount: 1.5, lastTickUtc: 'nope', recentActions: [null, { kind: 'error' }, { tsUtcMs: 5, kind: 'Bad Kind' }] });
  assert.equal(s.queue, null);
  assert.equal(s.counts, null);
  assert.equal(s.tickCount, null);
  assert.equal(s.lastTickMs, null);
  assert.equal(s.recent.length, 0);
});

test('fetch: 404/401/403 mean the route is missing; 500 and a bad body fail; a version this page does not know is unsupported', async () => {
  for (const code of [404, 401, 403]) assert.equal((await load(res(code, {})).fetchAgentStatus()).kind, 'missing');
  assert.equal((await load(res(200, { schemaVersion: 1, available: false })).fetchAgentStatus()).kind, 'missing');
  assert.equal((await load(res(500, {})).fetchAgentStatus()).kind, 'failed');
  assert.equal((await load(res(200, { nope: 1 })).fetchAgentStatus()).kind, 'failed');
  assert.equal((await load(res(200, { ...GOOD, schemaVersion: 9 })).fetchAgentStatus()).kind, 'unsupported');
  assert.equal((await load(async () => { throw new Error('offline'); }).fetchAgentStatus()).kind, 'failed');
  assert.equal((await load(res(200, GOOD)).fetchAgentStatus()).kind, 'status');
});

test('Agent is a registered, admin-only page in the agents group with search words', () => {
  const s = fs.readFileSync(path.join(__dirname, '../../src/v2/lib/settings-search.ts'), 'utf8');
  assert.match(s, /'Archive', 'Agent'\] as const/);
  assert.match(s, /id: 'agents-automation', pages: \['Agent', 'Environments', 'Integrations'\]/);
  assert.match(s, /SETTINGS_ADMIN_ONLY = \[.*'Agent'\] as const/);
  assert.match(s, /\n  Agent: '/);
});
