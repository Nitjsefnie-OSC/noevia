'use strict';
// Redesign 1G slice 07: a live run's timeline in the Operator Console, from the person's own agent records (GET /api/agents/audit).
// jsdom through Vite SSR (tests/client/v2-dom-harness.cjs); synthetic records only, no real run.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LIVE = [
  { id: 'run-a', title: 'Synthetic brief', channel: 'brief', state: 'done', elapsed: '1m', bucket: 'today' },
  { id: 'run-b', title: 'Second synthetic run', channel: 'brief', state: 'failed', elapsed: '2m', bucket: 'today' },
];
const T0 = Date.UTC(2026, 11, 13, 9, 0, 0);
const ROWS = [
  { id: 1, at: T0, runId: 'run-a', actor: 'user', action: 'run.start', target: null, outcome: 'ok', detailCode: 'brief' },
  { id: 2, at: T0 + 1000, runId: 'run-b', actor: 'user', action: 'run.start', target: null, outcome: 'ok', detailCode: 'brief' },
  { id: 3, at: T0 + 2000, runId: 'run-a', actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'started', detailCode: null },
  { id: 4, at: T0 + 3000, runId: 'run-a', actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'yielded', detailCode: null },
  { id: 5, at: T0 + 4000, runId: 'run-b', actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'refused', detailCode: 'model-changed' },
  { id: 6, at: T0 + 5000, runId: 'run-b', actor: 'agent', action: 'run.end', target: null, outcome: 'failed', detailCode: 'model-changed' },
  { id: 7, at: T0 + 6000, runId: 'run-a', actor: 'agent', action: 'model.call', target: 'Synthetic-27B', outcome: 'ok', detailCode: null },
  { id: 8, at: T0 + 7000, runId: 'run-a', actor: 'agent', action: 'run.end', target: null, outcome: 'done', detailCode: null },
  { id: 9, at: T0 + 8000, runId: null, actor: 'user', action: 'settings.put', target: null, outcome: 'ok', detailCode: null },
];
const newestFirst = (rows) => [...rows].sort((a, b) => b.id - a.id);

async function consoleView(d, props) {
  const { ConsoleView } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  await d.mount(d.React.createElement(ConsoleView, { focus: null, ...props }));
  await d.settle(150);
}
const steps = (d) => d.qa('[data-run-timeline] li').map((li) => [li.dataset.step, li.querySelector('span span').textContent]);
const auditCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/agents/audit'));

test('model: a run keeps only its own records, oldest first, and each record maps to one step kind', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { runTimeline, stepFailed } = await d.ssr('/src/v2/lib/run-timeline.ts');
    const a = runTimeline(newestFirst(ROWS), 'run-a');
    assert.deepEqual(a.map((s) => s.kind), ['start', 'model', 'model', 'model', 'done']);
    assert.deepEqual(a.map((s) => s.outcome), ['ok', 'started', 'yielded', 'ok', 'done']);
    const b = runTimeline(ROWS, 'run-b');
    assert.deepEqual(b.map((s) => s.kind), ['start', 'model', 'failed']);
    assert.deepEqual(b.map(stepFailed), [false, true, true]);
    const odd = runTimeline([
      { id: 1, at: 1, runId: 'x', actor: 'system', action: 'run.cancel', target: null, outcome: 'ok', detailCode: 'stop' },
      { id: 2, at: 2, runId: 'x', actor: 'user', action: 'run.cancel', target: null, outcome: 'ok', detailCode: null },
      { id: 3, at: 3, runId: 'x', actor: 'system', action: 'reconcile', target: null, outcome: 'held', detailCode: 'needs_reconcile' },
      { id: 4, at: 4, runId: 'x', actor: 'system', action: 'reconcile', target: null, outcome: 'held', detailCode: 'restart' },
      { id: 5, at: 5, runId: 'x', actor: 'agent', action: 'tool.new', target: null, outcome: 'ok', detailCode: null },
      { id: 5, at: 5, runId: 'x', actor: 'agent', action: 'tool.new', target: null, outcome: 'ok', detailCode: null },
    ], 'x');
    assert.deepEqual(odd.map((s) => s.kind), ['stopped', 'cancelled', 'held', 'interrupted', 'other'], 'a repeated record id counts once');
  });
});

test('live console: the selected run shows its own timeline in order, with the model and reason codes as quiet detail; another run shows its own', async () => {
  const handler = (rel) => (rel.startsWith('/api/agents/audit') ? { entries: newestFirst(ROWS) } : undefined);
  await withDom(server, { role: 'admin', handler }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    await d.waitFor(() => d.q('[data-run-timeline] li'), { what: 'timeline' });
    assert.deepEqual(steps(d), [['start', 'Started by you'], ['model', 'Model call started'], ['model', 'Model stepped aside; the step runs again when it is quiet'], ['model', 'Model answered'], ['done', 'Finished']]);
    assert.match(d.q('[data-run-timeline] li[data-step="model"]').textContent, /Synthetic-27B/);
    assert.equal(d.q('[data-run-timeline] time').getAttribute('datetime'), new Date(T0).toISOString());
    assert.equal(d.q('[data-testid="console-no-run-detail"]'), null);
    assert.match(auditCalls(d)[0].url, /limit=100/);
    await d.click(d.qa('button[aria-pressed]').find((b) => b.textContent.includes('Second synthetic run')));
    await d.waitFor(() => steps(d).length === 3, { what: 'second timeline' });
    assert.deepEqual(steps(d), [['start', 'Started by you'], ['model', 'Model answer refused'], ['failed', 'Failed']]);
    assert.match(d.q('[data-run-timeline] li[data-step="failed"]').textContent, /model-changed/);
    assert.ok(d.q('[data-run-timeline] li[data-step="failed"] .text-danger'), 'a failure is in the danger colour');
    assert.equal(d.requests.filter((r) => r.method !== 'GET').length, 0, 'reading a timeline writes nothing');
  });
});

test('live console: records route off keeps the earlier note; a failed read offers Try again; a run with no records says so; older pages are read until the start is found', async () => {
  await withDom(server, { role: 'admin', handler: (rel) => (rel.startsWith('/api/agents/audit') ? json({ error: 'not found' }, 404) : undefined) }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    await d.waitFor(() => d.q('[data-testid="console-no-run-detail"]'), { what: 'off note' });
    assert.match(d.text(), /No run details for this session yet\./);
  });
  let fail = true;
  await withDom(server, { role: 'admin', handler: (rel) => (rel.startsWith('/api/agents/audit') ? (fail ? json({ error: 'boom' }, 500) : { entries: newestFirst(ROWS) }) : undefined) }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    await d.waitFor(() => d.q('[data-run-timeline] [role="alert"]'), { what: 'error' });
    assert.match(d.q('[data-run-timeline] [role="alert"]').textContent, /Could not read this run’s records\./);
    fail = false;
    await d.click(d.byText('[data-run-timeline] button', 'Try again'));
    await d.waitFor(() => steps(d).length === 5, { what: 'retry' });
  });
  await withDom(server, { role: 'admin', handler: (rel) => (rel.startsWith('/api/agents/audit') ? { entries: [] } : undefined) }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    await d.waitFor(() => /No records for this run yet\./.test(d.text()), { what: 'empty' });
  });
  // 100 newer records of other runs push run-a's start to the second page.
  const filler = Array.from({ length: 100 }, (_, i) => ({ id: 200 + i, at: T0 + 100000 + i, runId: 'other', actor: 'agent', action: 'model.call', target: 'X', outcome: 'ok', detailCode: null }));
  const pages = (rel) => {
    const before = Number(new URL(rel, 'http://x').searchParams.get('before')) || Infinity;
    return { entries: newestFirst([...ROWS, ...filler]).filter((e) => e.id < before).slice(0, 100) };
  };
  await withDom(server, { role: 'admin', handler: (rel) => (rel.startsWith('/api/agents/audit') ? pages(rel) : undefined) }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    await d.waitFor(() => steps(d).length === 5, { what: 'paged timeline' });
    assert.deepEqual(auditCalls(d).map((r) => new URL(r.url, 'http://x').searchParams.get('before')), [null, '200']);
  });
});
