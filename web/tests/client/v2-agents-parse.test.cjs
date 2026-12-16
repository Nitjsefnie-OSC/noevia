const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

// The parsing rules live in src/v2/data/agents-parse.ts. Its two wording helpers say their sentences through the language layer, so the file is loaded through
// Vite's SSR pipeline (the same way the screen tests load it) together with the `agents` words that the Agents surface registers.
const ROOT = path.join(__dirname, '..', '..');
const m = {};
let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  server = await createServer({ configFile: false, root: ROOT, server: { middlewareMode: true }, appType: 'custom', plugins: [(await import('@vitejs/plugin-react')).default()] });
  await server.ssrLoadModule('/src/v2/i18n/agents/index.ts');
  Object.assign(m, await server.ssrLoadModule('/src/v2/data/agents-parse.ts'));
});
test.after(async () => { await server.close(); });

// Real S1 examples (noevia#3423 contract).
const summary = { needsYou: 0, unread: 2, running: 1, since: 1795906800000, away: { finished: 3, outputs: 1, needs: 0, lines: ['Daily brief', 'Brief delayed: no model loaded'] }, agent: { name: 'Noevia agent', status: 'running', last: 1795950000000 } };
const briefing = { id: '5f0c1d9e8a7b6c5d4e3f2a1b0c9d8e7f', kind: 'briefing', channel: 'brief', title: 'Daily brief', createdAt: 1795950000000, readAt: null, dismissedAt: null, runId: '9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d', points: ['a', 'b'], links: [{ id: '1b2c', title: 'Daily brief', state: 'done' }], source: 'facts' };
const run = { id: '9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d', title: 'Daily brief', channel: 'brief', state: 'queued', elapsedMs: 0, bucket: 'active', trigger: 'manual', kind: 'brief', createdAt: 1795950000000, archived: false };

test('summary: epoch-ms last, since and away pass through', () => {
  const s = m.parseSummary(summary);
  assert.equal(s.agent.last, 1795950000000);
  assert.equal(s.since, 1795906800000);
  assert.equal(JSON.stringify(s.away.lines), JSON.stringify(['Daily brief', 'Brief delayed: no model loaded']));
  assert.equal(s.agent.status, 'running');
});
test('summary: last null stays null, never a string; bad status -> idle; non-object -> null', () => {
  assert.equal(m.parseSummary({ ...summary, agent: { name: 'x', status: 'weird', last: null } }).agent.last, null);
  assert.equal(m.parseSummary({ ...summary, agent: { name: 'x', status: 'weird', last: 'active now' } }).agent.last, null);
  assert.equal(m.parseSummary({ ...summary, agent: { name: 'x', status: 'weird', last: null } }).agent.status, 'idle');
  assert.equal(m.parseSummary(null), null);
  assert.equal(m.parseSummary([]), null);
});
test('summary: away lines capped at 5', () => {
  assert.equal(m.parseSummary({ ...summary, away: { ...summary.away, lines: ['1', '2', '3', '4', '5', '6', '7'] } }).away.lines.length, 5);
});
test('feed: runId (not run_id) is read; source and links kept; link state null allowed', () => {
  const f = m.parseFeedItem({ ...briefing, links: [{ id: 'x', title: 'Gone', state: null }] });
  assert.equal(f.runId, briefing.runId);
  assert.equal(f.source, 'facts');
  assert.equal(f.links[0].state, null);
  assert.equal(m.parseFeedItem({ ...briefing, runId: undefined, run_id: 'old' }).runId, undefined);
});
test('feed: unknown kind and rows without id are dropped; next is a number or null', () => {
  const r = m.parseFeed({ items: [briefing, { id: 'a', kind: 'mystery' }, { kind: 'update' }, null], next: 1795949000000 });
  assert.equal(r.items.length, 1);
  assert.equal(r.next, 1795949000000);
  assert.equal(m.parseFeed({ items: [] }).next, null);
  assert.equal(JSON.stringify(m.parseFeed('nope')), JSON.stringify({ items: [], next: null }));
});
test('feed: update item with read time keeps readAt', () => {
  const u = m.parseFeedItem({ id: 'u', kind: 'update', channel: 'brief', title: 'Brief delayed', createdAt: 5, readAt: 7, dismissedAt: null, body: 'b' });
  assert.equal(u.readAt, 7);
  assert.equal(u.body, 'b');
});
test('runs: bucket is needs-you|active|finished; an unknown bucket is derived from state', () => {
  assert.equal(m.parseRun(run).bucket, 'active');
  assert.equal(m.parseRun({ ...run, bucket: 'today', state: 'done' }).bucket, 'finished');
  assert.equal(m.parseRun({ ...run, bucket: undefined, state: 'needs-input' }).bucket, 'needs-you');
});
test('runs: all seven states accepted, unknown state dropped, archived flag', () => {
  for (const st of ['queued', 'running', 'needs-input', 'done', 'failed', 'cancelled', 'interrupted']) assert.equal(m.parseRun({ ...run, state: st }).state, st);
  assert.equal(m.parseRuns({ runs: [run, { ...run, id: 'z', state: 'weird' }] }).length, 1);
  assert.equal(m.parseRun({ ...run, archived: true }).archived, true);
});
test('settings: strict about paused boolean', () => {
  const s = m.parseSettings({ paused: false, fullAuto: false, dailyTokenCap: 300000, usedToday: 508, runTokenCap: 50000, maxRunSecs: 600 });
  assert.equal(s.usedToday, 508);
  assert.equal(m.parseSettings({ paused: 'no' }), null);
});
test('audit: keeps well-formed entries only', () => {
  const e = m.parseAudit({ entries: [{ id: 12, at: 1, runId: 'r', actor: 'agent', action: 'run.end', target: null, outcome: 'done', detailCode: null }, { id: 'x' }] });
  assert.equal(e.length, 1);
  assert.equal(e[0].action, 'run.end');
});
test('errors: codes map to one-line sentences; 404 off; 500 friendly', () => {
  assert.match(m.describeAgentsError(409, 'paused'), /paused/);
  assert.match(m.describeAgentsError(409, 'busy'), /in progress/);
  assert.match(m.describeAgentsError(409, 'cap'), /budget/);
  assert.match(m.describeAgentsError(409, 'active'), /still active/);
  assert.match(m.describeAgentsError(404, undefined, 'not found'), /not available/);
  assert.doesNotMatch(m.describeAgentsError(500, undefined, 'boom'), /500|boom/);
});
test('since: only a sane past epoch-ms is sent', () => {
  assert.equal(m.sinceToSend('1795900000000', 1795950000000), 1795900000000);
  assert.equal(m.sinceToSend(null, 5), undefined);
  assert.equal(m.sinceToSend('abc', 5), undefined);
  assert.equal(m.sinceToSend('9999999999999', 5), undefined);
  assert.equal(m.sinceToSend('0', 5), undefined);
});

test('pollDelayMs: fast only for live runs, slow otherwise, doubles per failure, capped', () => {
  assert.equal(m.pollDelayMs(false, 0), 30000);
  assert.equal(m.pollDelayMs(true, 0), 4000);
  assert.equal(m.pollDelayMs(true, 1), 8000);
  assert.equal(m.pollDelayMs(true, 3), 32000);
  assert.equal(m.pollDelayMs(true, 4), 60000);
  assert.equal(m.pollDelayMs(false, 1), 60000);
  assert.equal(m.pollDelayMs(false, 99), 60000);
  assert.equal(m.pollDelayMs(true, -2), 4000);
});

test('hasLiveRun: queued/running count, archived and finished do not', () => {
  assert.equal(m.hasLiveRun([]), false);
  assert.equal(m.hasLiveRun([{ state: 'done' }, { state: 'needs-input' }]), false);
  assert.equal(m.hasLiveRun([{ state: 'done' }, { state: 'queued' }]), true);
  assert.equal(m.hasLiveRun([{ state: 'running' }]), true);
  assert.equal(m.hasLiveRun([{ state: 'running', archived: true }]), false);
});

test('queued reason: only busy / no-model are accepted and each has readable text', () => {
  assert.equal(m.parseRunReason({ reason: 'busy' }), 'busy');
  assert.equal(m.parseRunReason({ reason: 'no-model' }), 'no-model');
  assert.equal(m.parseRunReason({ reason: 'loading' }), 'loading');
  assert.equal(m.parseRunReason({ reason: null }), null);
  assert.equal(m.parseRunReason({ reason: 'weird' }), null);
  assert.equal(m.parseRunReason(null), null);
  assert.equal(m.describeQueuedReason('busy'), 'waiting for a free engine');
  assert.equal(m.describeQueuedReason('no-model'), 'waiting for a chat model to be loaded');
  assert.equal(m.describeQueuedReason('loading'), 'loading a chat model');
});
