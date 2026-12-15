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

