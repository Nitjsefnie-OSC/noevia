'use strict';
// Slice 13g-f7: Native calibration runner & model evidence view backed by /api/models/calibration, /cancel, and /api/models/evidence.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('EngineCalibration displays evidence, validates confirmPause, starts and cancels calibration', async () => {
  let job = null;
  const starts = [];
  let cancels = 0;
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/models/calibration') && method === 'GET') {
      return { job, history: [{ at: 1765600000000, status: 'passed', result: { maxCtx: 65536 } }] };
    }
    if (rel === '/api/models/calibration' && method === 'POST') {
      starts.push(body);
      job = { id: 'cal-1', model: body.model, promptBudgetSeconds: body.promptBudgetSeconds, status: 'running', phase: 'probe', startedAt: 1765600001000 };
      return json(job, 202);
    }
    if (rel === '/api/models/calibration/cancel' && method === 'POST') {
      cancels++;
      job = { ...job, status: 'cancelled' };
      return json(job, 202);
    }
    if (rel.startsWith('/api/models/evidence') && method === 'GET') {
      return {
        model: 'Synth-27B',
        tracked: true,
        identityHash: 'a'.repeat(64),
        categories: [
          { category: 'context_limit', state: 'measured', value: 65536, result: null, at: 1765600000000, suite: 'native', limitations: [] },
          { category: 'throughput', state: 'unmeasured', value: null, result: null, at: null, suite: null, limitations: [] },
        ],
      };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineCalibration } = await d.ssr('/src/v2/surfaces/EngineCalibration.tsx');
    await d.mount(d.React.createElement(EngineCalibration, { model: 'Synth-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-model-evidence]'));
    assert.match(d.w.document.body.textContent || '', /context_limit/);

    const startBtn = d.w.document.querySelector('[data-calibration-start]');
    assert.ok(startBtn && startBtn.disabled, 'Start disabled until confirmPause checked');

    await d.click(d.w.document.querySelector('[data-calibration-confirm]'));
    assert.equal(startBtn.disabled, false, 'Start enabled after confirmPause');
    await d.click(startBtn);
    await d.waitFor(() => d.w.document.querySelector('[data-calibration-cancel]'));
    assert.equal(starts.length, 1);
    assert.deepEqual(starts[0], { model: 'Synth-27B', confirmPause: true, promptBudgetSeconds: 120 });

    await d.click(d.w.document.querySelector('[data-calibration-cancel]'));
    await d.waitFor(() => cancels === 1);
  });
});

test('EngineCalibration shows calm unavailable note on 404', async () => {
  const handler = (rel) => {
    if (rel.startsWith('/api/models/calibration')) return json({ error: 'Native calibration is unavailable' }, 404);
    if (rel.startsWith('/api/models/evidence')) return { model: 'Synth-27B', tracked: false, identityHash: null, categories: [] };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineCalibration } = await d.ssr('/src/v2/surfaces/EngineCalibration.tsx');
    await d.mount(d.React.createElement(EngineCalibration, { model: 'Synth-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-calibration-unavailable]'));
    assert.equal(d.w.document.querySelector('[data-calibration-start]'), null);
  });
});
