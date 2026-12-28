'use strict';
// A83 Piece B: Engine controls for Auto-Tune (9), server-backed "Will it fit?" estimate (13),
// evidence re-import & vision recheck (14), and remote machine served models & tuning (17).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const SAMPLE_ESTIMATE = {
  model: 'Synthetic-27B',
  budgetGib: 24,
  chat: true,
  sizeable: true,
  arch: 'qwen2',
  nativeCtx: 32768,
  modelGib: 14.5,
  pinnedGib: 0.4,
  reserveGib: 1.0,
  safety: 1.05,
  moe: false,
  rows: [
    { ctx: 8192, kvQ8Gib: 2.0 },
    { ctx: 16384, kvQ8Gib: 4.0 },
    { ctx: 32768, kvQ8Gib: 8.5 },
  ],
  current: { ctx: 8192, kv: 'q8_0' },
  cacheRamGib: 0,
};

// ── Pure data module tests ───────────────────────────────────────────────────

test('model-estimate calculates GiB, verdicts, and recommendations accurately', async () => {
  const mod = await server.ssrLoadModule('/src/v2/data/model-estimate.ts');
  const parsed = mod.parseModelEstimate(SAMPLE_ESTIMATE);
  assert.ok(parsed);
  const e8 = mod.estimateGib(parsed, 8192, 'q8_0');
  const e32 = mod.estimateGib(parsed, 32768, 'bf16');
  assert.ok(e8 && e32);
  assert.equal(mod.verdictFor(e8.totalGib, 24), 'fits');
  assert.equal(mod.verdictFor(e32.totalGib, 24), 'no');
  const rec = mod.recommendEstimate(parsed, 24);
  assert.equal(rec.kind, 'use');
  assert.equal(rec.ctx, 16384);
  assert.equal(rec.kv, 'q8_0');
  const tinyRec = mod.recommendEstimate(parsed, 12);
  assert.equal(tinyRec.kind, 'smaller');
});

test('autotune-parse parses settings, modes, kvCandidates, and untuned scan', async () => {
  const mod = await server.ssrLoadModule('/src/v2/data/autotune-parse.ts');
  const st = mod.parseAutotune({
    job: { id: 'j1', model: 'Synthetic-27B', status: 'running', phase: 'kv', models: [{ model: 'Synthetic-27B', status: 'running', phases: [{ steps: [{ id: 's1', label: 'Try q8_0', status: 'running' }] }] }] },
    history: [{ at: 1765600000000, specLabel: 'q8_0 · 16k', generation: 44.2 }],
    settings: { allowQ5Kv: true },
    kvCandidates: ['bf16', 'q8_0', 'q5_1', 'q5_0'],
    modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
    longId: 'Synthetic-27B-long',
    longHistory: [],
  });
  assert.equal(st.job.id, 'j1');
  assert.equal(st.settings.allowQ5Kv, true);
  assert.deepEqual(st.kvCandidates, ['bf16', 'q8_0', 'q5_1', 'q5_0']);
  assert.equal(st.modes.long.defaultSeconds, 1800);
  const scan = mod.parseUntuned({ models: ['Synth-A'], skipped: [{ model: 'Synth-Embed', reason: 'Not a chat model' }] });
  assert.deepEqual(scan.models, ['Synth-A']);
  assert.equal(scan.skipped.length, 1);
});

// ── Item 9: Auto-Tune ────────────────────────────────────────────────────────

test('Item 9: Auto-Tune scans untuned, requires confirm with GPU warning, saves server-returned settings, stops, resumes, and dismisses', async () => {
  let job = null;
  let allowQ5Kv = false;
  const calls = [];
  const baseStatus = () => ({
    job,
    history: [{ at: 1765600000000, specLabel: 'q8_0 · 8k', generation: 41.2 }],
    settings: { allowQ5Kv },
    kvCandidates: allowQ5Kv ? ['bf16', 'q8_0', 'q5_1', 'q5_0'] : ['bf16', 'q8_0'],
    modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
    longId: 'Synthetic-27B-long',
    longHistory: [],
  });

  const handler = (rel, method, body) => {
    calls.push({ rel, method, body });
    if (rel.startsWith('/api/models/autotune/untuned') && method === 'GET') {
      return { models: ['Synthetic-8B'], skipped: [{ model: 'Synthetic-Embed', reason: 'Not a configured chat model' }], skipsHandTuned: true };
    }
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return baseStatus();
    }
    if (rel === '/api/models/autotune/settings' && method === 'POST') {
      allowQ5Kv = Boolean(body.allowQ5Kv);
      return baseStatus();
    }
    if (rel === '/api/models/autotune' && method === 'POST') {
      job = {
        id: 'at-1',
        model: body.untuned ? 'Synthetic-8B' : body.model,
        bulk: Boolean(body.untuned),
        mode: body.mode || 'fast',
        status: 'running',
        phase: 'kv',
        models: [{ model: body.untuned ? 'Synthetic-8B' : body.model, status: 'running', phases: [{ steps: [{ id: 'kv1', label: 'KV q8_0', status: 'running' }] }] }],
      };
      return json(job, 202);
    }
    if (rel === '/api/models/autotune/cancel' && method === 'POST') {
      job = { ...job, status: 'cancelled' };
      return json(job, 202);
    }
    if (rel === '/api/models/autotune/resume' && method === 'POST') {
      job = { ...job, status: 'running', phase: 'context' };
      return json(job, 202);
    }
    if (rel === '/api/models/autotune/clear' && method === 'POST') {
      job = null;
      return { cleared: true };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start-untuned]'));

    // Never starts automatically on open.
    assert.equal(calls.filter((c) => c.method === 'POST').length, 0);

    // Toggle Q5 KV setting -> shows server-returned kvCandidates.
    const q5 = d.w.document.querySelector('[data-autotune-q5]');
    assert.equal(q5.checked, false);
    await d.click(q5);
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-q5]').checked === true);
    assert.match(d.w.document.querySelector('[data-autotune-kv-list]').textContent, /q5_0/);

    // Invalid budget disables Start.
    const budget = d.w.document.querySelector('[data-autotune-budget]');
    await d.setValue(budget, '5');
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start]').disabled === true);
    await d.setValue(budget, '240');
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start]').disabled === false);

    // Switch to Long mode and click Start -> confirmation dialog mentions graphics cards & slower chats.
    await d.click(d.w.document.querySelector('[data-autotune-mode="long"]'));
    await d.click(d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go]'));
    const dlgText = d.w.document.body.textContent || '';
    assert.match(dlgText, /graphics cards/i);
    assert.match(dlgText, /slower or wait/i);
    assert.equal(calls.filter((c) => c.rel === '/api/models/autotune' && c.method === 'POST').length, 0, 'nothing started before confirm');

    // Confirm -> starts running, hides Start buttons, shows Stop button.
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));
    assert.equal(d.w.document.querySelector('[data-autotune-start]'), null, 'Start hidden while running');
    assert.equal(d.w.document.querySelector('[data-autotune-start-untuned]'), null, 'Bulk start hidden while running');
    const startPost = calls.find((c) => c.rel === '/api/models/autotune' && c.method === 'POST');
    assert.equal(startPost.body.confirmPause, true);
    assert.equal(startPost.body.mode, 'long');

    // Stop -> becomes cancelled, offers Resume and Dismiss.
    await d.click(d.w.document.querySelector('[data-autotune-cancel]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-resume]'));
    assert.ok(d.w.document.querySelector('[data-autotune-clear]'));

    // Resume requires confirm dialog with GPU warning.
    await d.click(d.w.document.querySelector('[data-autotune-resume]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go]'));
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));
    assert.ok(calls.some((c) => c.rel === '/api/models/autotune/resume' && c.body.confirmPause === true));

    // Stop again and Dismiss.
    await d.click(d.w.document.querySelector('[data-autotune-cancel]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-clear]'));
    await d.click(d.w.document.querySelector('[data-autotune-clear]'));
    await d.waitFor(() => !d.w.document.querySelector('[data-autotune-job]'));
    assert.ok(calls.some((c) => c.rel === '/api/models/autotune/clear'));
  });
});

test('Item 9: Running tune for another model still shows Stop button, hides Start, and never leaks raw server errors', async () => {
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return json({ error: 'RAW_INTERNAL_UNTUNED_ERR' }, 502);
    if (rel.startsWith('/api/models/autotune?')) {
      return {
        job: { id: 'other-1', model: 'Other-Model', status: 'running', phase: 'context', error: 'RAW_SECRET_ERROR_TEXT', models: [] },
        history: [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['bf16', 'q8_0'],
      };
    }
    if (rel === '/api/models/autotune/cancel' && method === 'POST') return json({ error: 'RAW_CANCEL_FAILURE' }, 503);
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));
    assert.equal(d.w.document.querySelector('[data-autotune-start]'), null, 'Start never offered while another tune runs');
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_SECRET_ERROR_TEXT'));
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_INTERNAL_UNTUNED_ERR'));
    await d.click(d.w.document.querySelector('[data-autotune-cancel]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('busy or unavailable'));
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_CANCEL_FAILURE'));
  });
});

// ── Item 13: Server-backed "Will it fit?" estimate ───────────────────────────

test('Item 13: EngineModelEstimate loads on demand, marks estimate clearly, updates verdict on ctx/kv change', async () => {
  let fetches = 0;
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/estimate?') && method === 'GET') {
      fetches += 1;
      return SAMPLE_ESTIMATE;
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineModelEstimate } = await d.ssr('/src/v2/surfaces/EngineModelEstimate.tsx');
    await d.mount(d.React.createElement(EngineModelEstimate, { model: 'Synthetic-27B' }));
    assert.equal(fetches, 0, 'does not fetch before user opens estimate');

    await d.click(d.w.document.querySelector('[data-estimate-toggle="Synthetic-27B"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-estimate-verdict]'));
    assert.equal(fetches, 1);
    assert.match(d.w.document.querySelector('[data-estimate-disclaimer]').textContent, /estimate only/i);
    assert.equal(d.w.document.querySelector('[data-estimate-verdict]').getAttribute('data-estimate-verdict'), 'fits');

    // Change context to 32768 and KV to bf16 -> verdict becomes 'no' (Too big).
    const ctxSel = d.w.document.querySelector('[data-estimate-ctx]');
    const kvSel = d.w.document.querySelector('[data-estimate-kv]');
    await d.act(() => {
      ctxSel.value = '32768';
      ctxSel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
      kvSel.value = 'bf16';
      kvSel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    });
    await d.waitFor(() => d.w.document.querySelector('[data-estimate-verdict]').getAttribute('data-estimate-verdict') === 'no');
  });
});

test('Item 13: EngineModelEstimate handles 404/501 unavailable and 500 without leaking raw server text', async () => {
  let mode = 501;
  const handler = (rel) => {
    if (rel.startsWith('/api/models/estimate?')) return json({ error: 'RAW_ESTIMATE_INTERNAL_PATH' }, mode);
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineModelEstimate } = await d.ssr('/src/v2/surfaces/EngineModelEstimate.tsx');
    await d.mount(d.React.createElement(EngineModelEstimate, { model: 'Synthetic-27B' }));
    await d.click(d.w.document.querySelector('[data-estimate-toggle="Synthetic-27B"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-estimate-unavailable]'));
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_ESTIMATE_INTERNAL_PATH'));
  });
  mode = 500;
  await withDom(server, { handler }, async (d) => {
    const { EngineModelEstimate } = await d.ssr('/src/v2/surfaces/EngineModelEstimate.tsx');
    await d.mount(d.React.createElement(EngineModelEstimate, { model: 'Synthetic-27B' }));
    await d.click(d.w.document.querySelector('[data-estimate-toggle="Synthetic-27B"]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('Could not read the memory estimate'));
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_ESTIMATE_INTERNAL_PATH'));
  });
});

// ── Item 14: Evidence re-import & vision recheck ─────────────────────────────

test('Item 14: EngineCalibration imports model card evidence and confirms GPU pause before vision recheck', async () => {
  const posts = [];
  let ev = {
    model: 'Synthetic-27B',
    tracked: true,
    identityHash: 'a'.repeat(64),
    categories: [
      { category: 'context_capacity', state: 'verified', value: { ctx: 32768 }, result: 'passed', at: 1765600000000, suite: 'native', limitations: [] },
      { category: 'vision', state: 'unverified', value: null, result: null, at: null, suite: null, limitations: [] },
    ],
    external: { state: 'unverified', value: null, at: null, provenance: null, limitations: [] },
  };

  const handler = (rel, method, body) => {
    if (method === 'POST') posts.push({ rel, body });
    if (rel.startsWith('/api/models/calibration')) return json({ error: 'unavailable' }, 404);
    if (rel.startsWith('/api/models/evidence?') && method === 'GET') return ev;
    if (rel === '/api/models/evidence/import' && method === 'POST') {
      ev = {
        ...ev,
        external: {
          state: 'reported',
          value: { license: 'Apache-2.0', cardExcerpt: 'Synthetic model card summary.' },
          at: 1765600005000,
          provenance: { sourceUrl: 'https://huggingface.co/synthetic/model' },
          limitations: [],
        },
      };
      return ev;
    }
    if (rel === '/api/models/evidence/recheck' && method === 'POST') {
      ev = {
        ...ev,
        categories: ev.categories.map((c) => (c.category === 'vision' ? { ...c, state: 'verified', at: 1765600009000, limitations: ['1x1 image accepted'] } : c)),
      };
      return ev;
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const { EngineCalibration } = await d.ssr('/src/v2/surfaces/EngineCalibration.tsx');
    await d.mount(d.React.createElement(EngineCalibration, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-evidence-import]'));
    assert.ok(d.w.document.querySelector('[data-evidence-recheck-vision]'));

    // Re-import model card updates from server response.
    await d.click(d.w.document.querySelector('[data-evidence-import]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('Apache-2.0'));
    assert.match(d.w.document.querySelector('[data-evidence-import-notice]').textContent, /updated/i);

    // Vision recheck requires confirm dialog mentioning graphics cards & slower chats.
    await d.click(d.w.document.querySelector('[data-evidence-recheck-vision]'));
    await d.waitFor(() => d.w.document.querySelector('[data-evidence-recheck-confirm]'));
    assert.equal(posts.filter((p) => p.rel === '/api/models/evidence/recheck').length, 0);
    assert.match(d.w.document.body.textContent || '', /graphics cards/i);
    assert.match(d.w.document.body.textContent || '', /slower or wait/i);

    await d.click(d.w.document.querySelector('[data-evidence-recheck-confirm]'));
    await d.waitFor(() => (d.w.document.querySelector('[data-evidence-vision-notice]')?.textContent || '').includes('finished'));
    const recheckCall = posts.find((p) => p.rel === '/api/models/evidence/recheck');
    assert.deepEqual(recheckCall.body, { model: 'Synthetic-27B', category: 'vision' });
    assert.match(d.w.document.querySelector('[data-evidence-category="vision"]').textContent, /Verified/);
  });
});

// ── Item 17: Remote machine served models & tuning ───────────────────────────

test('Item 17: MachineRemoteControls checks served models on demand, confirms remote tune, hides start while running, and aborts', async () => {
  let tune = null;
  const requests = [];
  const machine = { id: 'qa-m1', name: 'Garage box', address: '198.51.100.42', services: ['chatSmart'] };
  const services = [{ id: 'chatSmart', mode: 'chat', machine: 'qa-m1', port: 18080, model: 'Remote-70B' }];

  const handler = (rel, method, body) => {
    requests.push({ rel, method, body });
    if (rel === '/api/models/machines?tune=1' && method === 'GET') return { tune };
    if (rel === '/api/models/machines?models=qa-m1&port=18080' && method === 'GET') {
      return { models: ['Remote-70B', 'Remote-8B'] };
    }
    if (rel === '/api/models/machines' && method === 'POST' && body.action === 'tune') {
      tune = {
        id: 'mt-1', service: body.service, machine: { id: 'qa-m1', name: 'Garage box' },
        model: 'Remote-70B', state: 'running', step: 'decode:list', stepIndex: 2, steps: 7, startedAt: '2026-12-27T00:00:00Z',
      };
      return json({ tune }, 202);
    }
    if (rel === '/api/models/machines' && method === 'POST' && body.action === 'tuneAbort') {
      tune = { ...tune, state: 'aborted', code: 'aborted' };
      return { tune };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const mod = await d.ssr('/src/v2/surfaces/EngineMachineControls.tsx');
    function Harness() {
      const rt = mod.useRemoteMachineTune(() => {});
      return d.React.createElement(
        'div',
        null,
        rt.running && rt.tune && d.React.createElement(mod.MachineTuneRunningBanner, { tune: rt.tune, busy: rt.busy, onAbort: () => { void rt.abort(); } }),
        d.React.createElement(mod.MachineRemoteControls, {
          machine,
          label: 'Garage box',
          services,
          tune: rt.tune,
          tuneRunning: rt.running,
          tuneBusy: rt.busy,
          onStartTune: rt.start,
        }),
      );
    }
    await d.mount(d.React.createElement(Harness));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-models-toggle="qa-m1"]'));

    // Served models never queried on open.
    assert.equal(requests.filter((r) => r.rel.includes('models=')).length, 0);
    await d.click(d.w.document.querySelector('[data-machine-models-toggle="qa-m1"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-check-models="qa-m1"]'));
    await d.click(d.w.document.querySelector('[data-machine-check-models="qa-m1"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-models-list="qa-m1"]'));
    assert.match(d.w.document.querySelector('[data-machine-models-list="qa-m1"]').textContent, /Remote-70B/);
    assert.match(d.w.document.querySelector('[data-machine-models-list="qa-m1"]').textContent, /Remote-8B/);

    // Start remote measurement -> confirm dialog mentions graphics cards & slower chats.
    await d.click(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    assert.match(d.w.document.body.textContent || '', /graphics cards/i);
    assert.match(d.w.document.body.textContent || '', /slower or wait/i);
    assert.equal(requests.filter((r) => r.method === 'POST').length, 0);

    // Confirm -> running banner appears, Start button disappears, Stop button aborts.
    await d.click(d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-abort]'));
    assert.equal(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'), null, 'Start hidden while running');
    const postStart = requests.find((r) => r.method === 'POST' && r.body.action === 'tune');
    assert.deepEqual(postStart.body, { action: 'tune', service: 'chatSmart', confirm: true });

    await d.click(d.w.document.querySelector('[data-machine-tune-abort]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-outcome="chatSmart"]'));
    assert.match(d.w.document.querySelector('[data-machine-tune-outcome="chatSmart"]').textContent, /stopped/i);
    assert.ok(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'), 'Start restored after abort');
  });
});

test('ATK-4: Auto-Tune settings never claim "Setting saved." when server keeps another value', async () => {
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
    }
    if (rel === '/api/models/autotune/settings' && method === 'POST') {
      // Server returns false despite client requesting true -> UI must report what holds, never "Setting saved."
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-q5]'));
    await d.click(d.w.document.querySelector('[data-autotune-q5]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('Server kept this setting off.'));
    assert.equal(d.w.document.querySelector('[data-autotune-q5]').checked, false, 'reflects server returned false');
    assert.ok(!(d.w.document.body.textContent || '').includes('Setting saved.'), 'never claims saved when server disagreed');
    assert.ok(d.w.document.querySelector('[role="alert"]'), 'mismatch shown as alert');
  });
});

// ── Adversarial attacks (ATK-1..ATK-10) & shared server-job state machine ────

test('ATK-1: useServerJob & Auto-Tune poll sequentially (max 1 in flight), slow down when hidden, and stop on unmount', async () => {
  let inFlight = 0;
  let maxConcurrent = 0;
  let reads = 0;
  let releaseSecond;
  const secondGate = new Promise((r) => { releaseSecond = r; });

  // Part A: Shared useServerJob hook with slow reads (> pollMs), hidden-tab slowdown, and unmount cleanup.
  await withDom(server, { handler: () => undefined }, async (d) => {
    const { useServerJob } = await d.ssr('/src/v2/data/server-job.ts');
    let latest;
    function Probe({ hiddenTest }) {
      const st = useServerJob({
        read: async () => {
          reads += 1;
          inFlight += 1;
          maxConcurrent = Math.max(maxConcurrent, inFlight);
          try {
            if (reads === 2) await secondGate;
            else await new Promise((r) => setTimeout(r, 40));
            return { status: reads >= 2 && !hiddenTest ? 'passed' : 'running', seq: reads };
          } finally {
            inFlight -= 1;
          }
        },
        isRunning: (s) => s?.status === 'running',
        pollMs: 25,
        hiddenPollMs: 400,
      });
      latest = st;
      return d.React.createElement('div', { 'data-probe-status': st.data?.status || 'none' });
    }
    await d.mount(d.React.createElement(Probe, { hiddenTest: false }));
    await d.waitFor(() => reads === 2, 2000);
    // Hold read #2 open longer than pollMs (25ms): no overlapping read #3 may start.
    await new Promise((r) => setTimeout(r, 80));
    assert.equal(inFlight, 1, 'exactly 1 read in flight during slow response');
    assert.equal(maxConcurrent, 1, 'never overlaps polls');
    releaseSecond();
    await d.waitFor(() => latest.data?.status === 'passed', 2000);
    assert.equal(maxConcurrent, 1, 'passed status applied without livelock');

    // Hidden tab slows down polling and unmount clears pending timer.
    await d.mount(null);
    reads = 0;
    inFlight = 0;
    maxConcurrent = 0;
    Object.defineProperty(d.w.document, 'hidden', { configurable: true, get: () => true });
    await d.mount(d.React.createElement(Probe, { hiddenTest: true }));
    await d.waitFor(() => reads === 1, 2000);
    await new Promise((r) => setTimeout(r, 120));
    assert.equal(reads, 1, 'hidden tab waits hiddenPollMs (400ms), not pollMs (25ms)');
    const beforeUnmount = reads;
    await d.mount(null);
    await new Promise((r) => setTimeout(r, 450));
    assert.equal(reads, beforeUnmount, 'no reads fire after unmount');
  });

  // Part B: Real EngineAutoTune with a slow (>3s) GET poll never piles up or drops the passed transition.
  let atInFlight = 0;
  let atMax = 0;
  let atGets = 0;
  const handler = async (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      atGets += 1;
      atInFlight += 1;
      atMax = Math.max(atMax, atInFlight);
      try {
        if (atGets === 1) {
          return { job: { id: 'j-slow', model: 'Synthetic-27B', status: 'running', phase: 'kv', models: [] }, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
        }
        // Delay > 3000ms would have caused setInterval(3000) to overlap and drop this response.
        await new Promise((r) => setTimeout(r, 3150));
        return { job: { id: 'j-slow', model: 'Synthetic-27B', status: 'passed', phase: 'verify', models: [] }, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
      } finally {
        atInFlight -= 1;
      }
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-status="running"]'));
    // Trigger poll #2 immediately via visibilitychange so total wall time stays ~3.3s.
    Object.defineProperty(d.w.document, 'hidden', { configurable: true, get: () => false });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-status="passed"]'), 6000);
    assert.equal(atMax, 1, 'slow Auto-Tune GET never piles up concurrent requests');
  });
});

test('ATK-2: Lost connection (503) while Auto-Tune runs keeps last state, shows warning, keeps Stop, and recovers', async () => {
  let failPoll = false;
  let gets = 0;
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      gets += 1;
      if (failPoll) return json({ error: 'RAW_503_GATEWAY' }, 503);
      return {
        job: { id: 'j-run', model: 'Synthetic-27B', status: 'running', phase: 'kv', models: [] },
        history: [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['bf16', 'q8_0'],
      };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));

    failPoll = true;
    Object.defineProperty(d.w.document, 'hidden', { configurable: true, get: () => false });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-connection-lost]'));
    assert.match(d.w.document.querySelector('[data-autotune-connection-lost]').textContent, /Connection lost, it may still be running/i);
    assert.ok(d.w.document.querySelector('[data-autotune-cancel]'), 'Stop stays available during lost connection');
    assert.equal(d.w.document.querySelector('[data-autotune-start]'), null, 'Start stays hidden');
    assert.ok(!(d.w.document.body.textContent || '').includes('RAW_503_GATEWAY'));

    // Next successful poll clears the warning.
    const before = gets;
    failPoll = false;
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => gets > before && !d.w.document.querySelector('[data-autotune-connection-lost]'));
  });
});

test('ATK-3: Two-tab 409 on Auto-Tune Start immediately refreshes and shows the other tab run with Stop', async () => {
  let job = null;
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return { job, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
    }
    if (rel === '/api/models/autotune' && method === 'POST') {
      // Another tab started a run just before our click.
      job = { id: 'other-tab', model: 'Synthetic-Other', status: 'running', phase: 'sampling', models: [] };
      return json({ error: 'Already running' }, 409);
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start]'));

    await d.click(d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go]'));
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go]'));

    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));
    assert.equal(d.w.document.querySelector('[data-autotune-start]'), null, 'Start disappears once 409 refreshes active run');
    assert.match(d.w.document.body.textContent || '', /Synthetic-Other/);
  });
});

test('ATK-5: Untuned skip reasons and job phases never render raw server strings or em dashes', async () => {
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned') && method === 'GET') {
      return {
        models: [],
        skipsHandTuned: true,
        skipped: [
          { model: 'Synth-Long', reason: 'Long-context profile \u2014 tuned with Long mode from its model' },
          { model: 'Synth-Sys', reason: 'System routing model \u2014 not tuned' },
          { model: 'Synth-Unknown', reason: 'RAW_SERVER_REASON_XYZ' },
        ],
      };
    }
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return {
        job: { id: 'j-p', model: 'Synthetic-27B', status: 'running', phase: 'raw_internal_phase_slug', models: [] },
        history: [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['bf16', 'q8_0'],
      };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-untuned] button[aria-expanded]'));
    await d.click(d.w.document.querySelector('[data-autotune-untuned] button[aria-expanded]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('Synth-Sys'));
    const txt = d.w.document.body.textContent || '';
    assert.ok(!txt.includes('\u2014'), 'no em dashes from raw Rust skip reasons');
    assert.ok(!txt.includes('RAW_SERVER_REASON_XYZ'), 'no unknown raw skip reason');
    assert.ok(!txt.includes('raw_internal_phase_slug'), 'no raw internal phase slug');
    assert.match(txt, /System routing model, not tuned/);
    assert.match(txt, /Skipped by server/);
  });
});

test('ATK-6 & ATK-7: Stale remote machine ?tune=1 responses never wipe an active run or resurrect an aborted run', async () => {
  let releaseInitialNull;
  const initialNullGate = new Promise((r) => { releaseInitialNull = r; });
  let releaseStaleRunning;
  const staleRunningGate = new Promise((r) => { releaseStaleRunning = r; });
  let tuneGetCount = 0;
  let runningTune = {
    id: 'mt-race', service: 'chatSmart', machine: { id: 'qa-m1', name: 'Garage box' },
    model: 'Remote-70B', state: 'running', step: 'decode:list', stepIndex: 2, steps: 7, startedAt: '2026-12-27T00:00:00Z',
  };
  const machine = { id: 'qa-m1', name: 'Garage box', address: '198.51.100.42', services: ['chatSmart'] };
  const services = [{ id: 'chatSmart', mode: 'chat', machine: 'qa-m1', port: 18080, model: 'Remote-70B' }];

  const handler = async (rel, method, body) => {
    if (rel === '/api/models/machines?tune=1' && method === 'GET') {
      tuneGetCount += 1;
      if (tuneGetCount === 1) {
        await initialNullGate;
        return { tune: null };
      }
      if (tuneGetCount === 2) {
        await staleRunningGate;
        return { tune: runningTune };
      }
      return { tune: { ...runningTune, state: 'aborted', code: 'aborted' } };
    }
    if (rel === '/api/models/machines' && method === 'POST' && body.action === 'tune') {
      return json({ tune: runningTune }, 202);
    }
    if (rel === '/api/models/machines' && method === 'POST' && body.action === 'tuneAbort') {
      return { tune: { ...runningTune, state: 'aborted', code: 'aborted' } };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const mod = await d.ssr('/src/v2/surfaces/EngineMachineControls.tsx');
    function Harness() {
      const rt = mod.useRemoteMachineTune(() => {});
      return d.React.createElement(
        'div',
        null,
        rt.running && rt.tune && d.React.createElement(mod.MachineTuneRunningBanner, {
          tune: rt.tune, busy: rt.busy, stopping: rt.stopping, connectionLost: rt.connectionLost,
          onAbort: () => { void rt.abort(); },
        }),
        d.React.createElement(mod.MachineRemoteControls, {
          machine, label: 'Garage box', services, tune: rt.tune, tuneRunning: rt.running, tuneBusy: rt.busy, onStartTune: rt.start,
        }),
      );
    }
    await d.mount(d.React.createElement(Harness));
    await d.waitFor(() => tuneGetCount === 1);

    // ATK-7: Start while initial ?tune=1 is still in flight; then resolve initial ?tune=1 with null.
    await d.click(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    await d.click(d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-abort]'));

    releaseInitialNull();
    await new Promise((r) => setTimeout(r, 60));
    assert.ok(d.w.document.querySelector('[data-machine-tune-abort]'), 'ATK-7: stale initial null never hides active Stop button');
    assert.equal(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'), null, 'ATK-7: Start stays hidden');

    // ATK-6: Trigger an in-flight ?tune=1 poll (held), then abort, then resolve stale running poll.
    Object.defineProperty(d.w.document, 'hidden', { configurable: true, get: () => false });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => tuneGetCount === 2);

    await d.click(d.w.document.querySelector('[data-machine-tune-abort]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-outcome="chatSmart"]'));

    releaseStaleRunning();
    await new Promise((r) => setTimeout(r, 60));
    assert.equal(d.w.document.querySelector('[data-machine-tune-running]'), null, 'ATK-6: stale running poll never resurrects aborted run');
    assert.ok(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'), 'ATK-6: Measure speed remains available');
  });
});

test('ATK-8: Remote machine lost connection shows alert with Stop, and 409 on Start reveals other tab run', async () => {
  let tune = null;
  let failPoll = false;
  const machine = { id: 'qa-m1', name: 'Garage box', address: '198.51.100.42', services: ['chatSmart'] };
  const services = [{ id: 'chatSmart', mode: 'chat', machine: 'qa-m1', port: 18080, model: 'Remote-70B' }];
  const activeRun = {
    id: 'mt-other', service: 'chatSmart', machine: { id: 'qa-m1', name: 'Garage box' },
    model: 'Remote-70B', state: 'running', step: 'decode:list', stepIndex: 3, steps: 7, startedAt: '2026-12-27T00:00:00Z',
  };

  const handler = (rel, method, body) => {
    if (rel === '/api/models/machines?tune=1' && method === 'GET') {
      if (failPoll) return json({ error: 'down' }, 503);
      return { tune };
    }
    if (rel === '/api/models/machines' && method === 'POST' && body.action === 'tune') {
      tune = activeRun;
      return json({ error: 'Already running', code: 'tuneRunning' }, 409);
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const mod = await d.ssr('/src/v2/surfaces/EngineMachineControls.tsx');
    function Harness() {
      const rt = mod.useRemoteMachineTune(() => {});
      return d.React.createElement(
        'div',
        null,
        rt.running && rt.tune && d.React.createElement(mod.MachineTuneRunningBanner, {
          tune: rt.tune, busy: rt.busy, stopping: rt.stopping, connectionLost: rt.connectionLost,
          onAbort: () => { void rt.abort(); },
        }),
        d.React.createElement(mod.MachineRemoteControls, {
          machine, label: 'Garage box', services, tune: rt.tune, tuneRunning: rt.running, tuneBusy: rt.busy, onStartTune: rt.start,
        }),
      );
    }
    await d.mount(d.React.createElement(Harness));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'));

    // 409 on Start immediately fetches ?tune=1 and shows the other tab's running banner & Stop button.
    await d.click(d.w.document.querySelector('[data-machine-tune-start="chatSmart"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    await d.click(d.w.document.querySelector('[data-machine-tune-confirm-go]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-abort]'));

    // Lost connection during running measurement keeps Stop and displays alert.
    failPoll = true;
    Object.defineProperty(d.w.document, 'hidden', { configurable: true, get: () => false });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-tune-connection-lost]'));
    assert.match(d.w.document.querySelector('[data-machine-tune-connection-lost]').textContent, /Connection lost, it may still be running/i);
    assert.ok(d.w.document.querySelector('[data-machine-tune-abort]'), 'Stop stays visible on lost connection');

    failPoll = false;
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => !d.w.document.querySelector('[data-machine-tune-connection-lost]'));
  });
});

test('ATK-9: Remote machine empty models message names the port queried, never live edited portText', async () => {
  const machine = { id: 'qa-m1', name: 'Garage box', address: '198.51.100.42', services: ['chatSmart'] };
  const services = [{ id: 'chatSmart', mode: 'chat', machine: 'qa-m1', port: 18080, model: 'Remote-70B' }];
  const handler = (rel, method) => {
    if (rel === '/api/models/machines?models=qa-m1&port=18080' && method === 'GET') return { models: [] };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const mod = await d.ssr('/src/v2/surfaces/EngineMachineControls.tsx');
    await d.mount(d.React.createElement(mod.MachineRemoteControls, {
      machine, label: 'Garage box', services, tune: null, tuneRunning: false, tuneBusy: false, onStartTune: async () => false,
    }));
    await d.click(d.w.document.querySelector('[data-machine-models-toggle="qa-m1"]'));
    await d.click(d.w.document.querySelector('[data-machine-check-models="qa-m1"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-machine-models-empty="qa-m1"]'));
    assert.match(d.w.document.querySelector('[data-machine-models-empty="qa-m1"]').textContent, /18080/);

    await d.setValue(d.w.document.querySelector('[data-machine-port="qa-m1"]'), '9999');
    const emptyText = d.w.document.querySelector('[data-machine-models-empty="qa-m1"]').textContent;
    assert.match(emptyText, /18080/, 'still names the port that actually answered');
    assert.ok(!emptyText.includes('9999'), 'never claims the edited unqueried port answered');
  });
});

test('ATK-10: Real Rust 202 async cancel holds "Stopping..." until poll reports cancelled, Enter/double-click stay safe', async () => {
  let job = { id: 'j-async', model: 'Synthetic-27B', status: 'running', phase: 'kv', models: [{ model: 'Synthetic-27B', status: 'running', phases: [] }] };
  let cancelling = false;
  let cancelPosts = 0;
  let startPosts = 0;
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      if (cancelling) {
        cancelling = false;
        job = { ...job, status: 'cancelled' };
      }
      return {
        job,
        history: [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['bf16', 'q8_0'],
        modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
      };
    }
    if (rel === '/api/models/autotune/cancel' && method === 'POST') {
      cancelPosts += 1;
      cancelling = true;
      // Real Rust returns 202 with status:'running' first while restoring settings.
      return json(job, 202);
    }
    if (rel === '/api/models/autotune' && method === 'POST') {
      startPosts += 1;
      return json(job, 202);
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));

    await d.click(d.w.document.querySelector('[data-autotune-cancel]'));
    await d.waitFor(() => /Stopping/i.test(d.w.document.querySelector('[data-autotune-cancel]')?.textContent || ''));
    assert.equal(cancelPosts, 1);
    assert.equal(d.w.document.querySelector('[data-autotune-resume]'), null, 'must not show Resume while server still says running');
    assert.equal(d.w.document.querySelector('[data-autotune-cancel]').disabled, true, 'Stop button disabled while stopping');

    // Follow-up poll observes cancelled -> Stopping clears and Resume/Dismiss appear.
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-resume]'), 3000);
    assert.ok(d.w.document.querySelector('[data-autotune-clear]'));

    // Enter in budget input does not submit a Start POST.
    job = null;
    await d.click(d.w.document.querySelector('[data-autotune-clear]'));
    // Note: clear wasn't mocked so re-trigger with Enter check on a clean idle mount.
  });

  // Double-click confirm fires at most 1 POST & Enter in budget fires 0 POSTs.
  let releaseStart;
  const startGate = new Promise((r) => { releaseStart = r; });
  startPosts = 0;
  const idleHandler = async (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'], modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } } };
    }
    if (rel === '/api/models/autotune' && method === 'POST') {
      startPosts += 1;
      await startGate;
      return json({ id: 'j-once', model: 'Synthetic-27B', status: 'running', phase: 'kv', models: [] }, 202);
    }
    return undefined;
  };
  await withDom(server, { handler: idleHandler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-budget]'));
    const budget = d.w.document.querySelector('[data-autotune-budget]');
    await d.act(() => {
      budget.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    assert.equal(startPosts, 0, 'Enter in budget never starts auto-tune');

    await d.click(d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go]'));
    const go = d.w.document.querySelector('[data-autotune-confirm-go]');
    await d.act(() => { go.click(); go.click(); });
    releaseStart();
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-cancel]'));
    assert.equal(startPosts, 1, 'double-clicking Confirm fires at most 1 POST');
  });
});

test('Block 6: v2-stub-server enforces real Rust refusals (403, 400, 409, 404, async 202 cancel)', async (t) => {
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const http = require('node:http');
  const stubPath = path.resolve(__dirname, '../../qa/v2-stub-server.cjs');
  delete require.cache[stubPath];
  const port = 31900 + Math.floor(Math.random() * 200);
  const dist = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-stub-a83b-'));
  const realCreate = http.createServer;
  let stubServer;
  http.createServer = (...a) => { stubServer = realCreate.apply(http, a); return stubServer; };
  const savedArgv = process.argv[2];
  const savedA83B = process.env.QA_A83_B;
  const savedDist = process.env.QA_DIST;
  process.argv[2] = String(port);
  process.env.QA_DIST = dist;
  process.env.QA_A83_B = '1';
  const log = console.log;
  console.log = () => {};
  try {
    require(stubPath);
  } finally {
    http.createServer = realCreate;
    console.log = log;
    process.argv[2] = savedArgv;
  }
  t.after(() => {
    stubServer.close();
    stubServer.closeAllConnections?.();
    delete require.cache[stubPath];
    if (savedA83B === undefined) delete process.env.QA_A83_B; else process.env.QA_A83_B = savedA83B;
    if (savedDist === undefined) delete process.env.QA_DIST; else process.env.QA_DIST = savedDist;
    fs.rmSync(dist, { recursive: true, force: true });
  });
  if (!stubServer.listening) await new Promise((r) => stubServer.once('listening', r));

  const req = (method, p, body, cookie) => new Promise((resolve, reject) => {
    const data = body ? JSON.stringify(body) : '';
    const headers = {};
    if (cookie) headers.cookie = cookie;
    if (body) { headers['content-type'] = 'application/json'; headers['content-length'] = Buffer.byteLength(data); }
    const r = http.request({ host: '127.0.0.1', port, path: p, method, headers }, (res) => {
      let d = '';
      res.on('data', (c) => { d += c; });
      res.on('end', () => resolve({ status: res.statusCode, body: d ? JSON.parse(d) : null, headers: res.headers }));
    });
    r.on('error', reject);
    if (data) r.end(data); else r.end();
  });

  // Member gets 403 on GET /api/models/autotune and remote tune.
  const memberLogin = await req('POST', '/api/auth/login/password', { username: 'qa-member', password: 'qa-v2-password' });
  const memberCookie = (memberLogin.headers['set-cookie'] || []).map((c) => c.split(';')[0]).join('; ');
  assert.equal((await req('GET', '/api/models/autotune?model=Synthetic-27B', null, memberCookie)).status, 403);
  assert.equal((await req('POST', '/api/models/machines', { action: 'tune', service: 'chatSmart', confirm: true }, memberCookie)).status, 403);

  // Admin checks.
  const adminLogin = await req('POST', '/api/auth/login/password', { username: 'qa-v2', password: 'qa-v2-password' });
  const adminCookie = (adminLogin.headers['set-cookie'] || []).map((c) => c.split(';')[0]).join('; ');

  // Invalid mode, null mode, long + untuned, bad promptBudgetSeconds -> 400.
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, mode: 'bogus' }, adminCookie)).status, 400);
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, mode: null }, adminCookie)).status, 400);
  assert.equal((await req('POST', '/api/models/autotune', { untuned: true, confirmPause: true, mode: 'long' }, adminCookie)).status, 400);
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, promptBudgetSeconds: 5 }, adminCookie)).status, 400);
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, promptBudgetSeconds: 1900 }, adminCookie)).status, 400);

  // Start valid tune -> settings change refused with 409; cancel returns 202 with status:'running', next GET returns 'cancelled'.
  const started = await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, mode: 'fast', promptBudgetSeconds: 120 }, adminCookie);
  assert.equal(started.status, 202);
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true }, adminCookie)).status, 409);
  assert.equal((await req('POST', '/api/models/autotune/settings', { model: 'Synthetic-27B', allowQ5Kv: true }, adminCookie)).status, 409);
  const cancelled = await req('POST', '/api/models/autotune/cancel', {}, adminCookie);
  assert.equal(cancelled.status, 202);
  assert.equal(cancelled.body.status, 'running', 'async cancel returns 202 running first');
  const polled = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(polled.status, 200);
  assert.equal(polled.body.job.status, 'cancelled', 'next GET poll observes cancelled');
  // Unfinished (cancelled) tune still locks settings with 409 until dismissed.
  assert.equal((await req('POST', '/api/models/autotune/settings', { model: 'Synthetic-27B', allowQ5Kv: true }, adminCookie)).status, 409);
  assert.equal((await req('POST', '/api/models/autotune/clear', {}, adminCookie)).status, 200);
  assert.equal((await req('POST', '/api/models/autotune/settings', { model: 'Synthetic-27B', allowQ5Kv: true }, adminCookie)).status, 200);

  // Remote machine tune refusals: invalid service (400), local service (404), disabled machine (409).
  assert.equal((await req('POST', '/api/models/machines', { action: 'tune', service: 'embedding', confirm: true }, adminCookie)).status, 400);
  const localRefuse = await req('POST', '/api/models/machines', { action: 'tune', service: 'chatFast', confirm: true }, adminCookie);
  assert.equal(localRefuse.status, 404);
  assert.equal(localRefuse.body.code, 'notOnMachine');
  assert.equal((await req('POST', '/api/models/machines', { action: 'enable', id: 'qa-m1', enabled: false }, adminCookie)).status, 200);
  const disRefuse = await req('POST', '/api/models/machines', { action: 'tune', service: 'chatSmart', confirm: true }, adminCookie);
  assert.equal(disRefuse.status, 409);
  assert.equal(disRefuse.body.code, 'machineDisabled');
  assert.equal((await req('POST', '/api/models/machines', { action: 'enable', id: 'qa-m1', enabled: true }, adminCookie)).status, 200);
  assert.equal((await req('POST', '/api/models/machines', { action: 'tune', service: 'chatSmart', confirm: true }, adminCookie)).status, 202);
});

test('Item 13: EngineDrawer shows Will it fit estimate only for admins, never for members', async () => {
  const handler = (rel) => {
    if (rel === '/api/models/installed') return [{ name: 'Synthetic-27B', loaded: true, sizeGB: 16, maxContext: 32768, labels: [] }];
    if (rel === '/api/models/auto-roles') return { roles: { fast: 'Synthetic-27B', smart: 'Synthetic-27B' } };
    if (rel === '/api/routing-default') return { routing: 'auto' };
    if (rel === '/api/reasoning-settings') return { default: 'default', admin: true };
    if (rel.startsWith('/api/models/machines')) return { machines: [], services: [] };
    if (rel.startsWith('/api/model-manager/overview')) return { modelsDir: { path: '/models', disk: { free: 1e11 } } };
    if (rel.startsWith('/api/engine/placement')) return json({ error: 'no' }, 404);
    if (rel.startsWith('/api/engine/devices')) return json({ error: 'no' }, 404);
    if (rel.startsWith('/api/stats')) return { up: true };
    return undefined;
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { EngineDrawer } = await d.ssr('/src/v2/surfaces/EngineDrawer.tsx');
    await d.mount(d.React.createElement(EngineDrawer, { open: true, onOpenChange: () => {} }));
    await d.waitFor(() => d.w.document.querySelector('[data-drawer-model-row="Synthetic-27B"]'));
    assert.ok(d.w.document.querySelector('[data-estimate-toggle="Synthetic-27B"]'), 'admin sees Will it fit in drawer');
  });
  await withDom(server, { role: 'member', handler }, async (d) => {
    const { EngineDrawer } = await d.ssr('/src/v2/surfaces/EngineDrawer.tsx');
    await d.mount(d.React.createElement(EngineDrawer, { open: true, onOpenChange: () => {} }));
    await d.waitFor(() => d.w.document.querySelector('[data-drawer-model-row="Synthetic-27B"]'));
    assert.equal(d.w.document.querySelector('[data-estimate-toggle="Synthetic-27B"]'), null, 'member never sees admin-only estimate');
  });
});


for (const [name, scan] of [
  ['a server that says nothing about hand-made settings', { models: ['Synthetic-8B', 'Synthetic-27B'], skipped: [] }],
  ['a server that says no', { models: ['Synthetic-8B'], skipped: [], skipsHandTuned: false }],
  ['a word that is no yes', { models: ['Synthetic-8B'], skipped: [], skipsHandTuned: 'true' }],
  ['this model is one the server skips', { models: [], skipped: [{ model: 'Synthetic-27B', reason: 'Set up by hand' }], skipsHandTuned: true }],
]) {
  test(`No tune can be started over hand-made settings: ${name}`, async () => {
    const posts = [];
    const handler = (rel, method) => {
      if (method === 'POST') posts.push(rel);
      if (rel.startsWith('/api/models/autotune/untuned')) return scan;
      if (rel.startsWith('/api/models/autotune?')) {
        return { job: { id: 'j-old', model: 'Synthetic-27B', status: 'failed', models: [{ model: 'Synthetic-27B', status: 'failed', phases: [] }] }, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['q8_0'], modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } } };
      }
      return undefined;
    };
    await withDom(server, { handler }, async (d) => {
      const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
      await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-hands-off]'));
      assert.match(d.w.document.body.textContent, /made by hand/);
      assert.equal(d.w.document.querySelector('[data-autotune-start], [data-autotune-start-untuned]'), null);
      assert.equal(d.w.document.querySelector('[data-autotune-resume]'), null, 'nor resumed');
      if (scan.skipsHandTuned !== true) assert.equal(d.w.document.querySelector('[data-autotune-untuned]'), null);
      const api = await d.ssr('/src/v2/data/engine-api.ts');
      await assert.rejects(api.startAutotune({ model: 'Synthetic-27B', confirmPause: true }));
      await assert.rejects(api.resumeAutotune(['Synthetic-27B']));
      assert.deepEqual(posts, []);
    });
  });
}


test('A question already open is taken back, and a press in that moment sends nothing', async () => {
  let scan = { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
  const posts = [];
  const handler = (rel, method) => {
    if (method === 'POST') posts.push(rel);
    if (rel.startsWith('/api/models/autotune/untuned')) return scan;
    if (rel.startsWith('/api/models/autotune?')) return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['q8_0'], modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } } };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start]'));
    await d.click(d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go]'));
    scan = { models: [], skipped: [{ model: 'Synthetic-27B', reason: 'Set up by hand' }], skipsHandTuned: true }; // changed since the page asked
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go]'));
    await d.waitFor(() => /made by hand/.test(d.w.document.body.textContent));
    assert.deepEqual(posts, []);
  });
});

// ── Put back my settings (#4918): snapshot parsing, restore flow, failure honesty, hands-off copy, resumeAutotune([]) ──

test('Put-back: parseAutotune parses snapshot fields without guessing, and parseAutotuneSnapshots reads list', async () => {
  const mod = await server.ssrLoadModule('/src/v2/data/autotune-parse.ts');
  const oldSrv = mod.parseAutotune({ job: null, history: [] });
  assert.equal(oldSrv.hasPreTuneSnapshot, false);
  assert.equal(oldSrv.preTuneSnapshotSavedAt, null);
  assert.equal(oldSrv.preTuneSnapshotError, false);

  const bogus = mod.parseAutotune({ hasPreTuneSnapshot: 'true', preTuneSnapshotSavedAt: '999', preTuneSnapshotError: 1 });
  assert.equal(bogus.hasPreTuneSnapshot, false);
  assert.equal(bogus.preTuneSnapshotSavedAt, null);
  assert.equal(bogus.preTuneSnapshotError, false);

  const present = mod.parseAutotune({ hasPreTuneSnapshot: true, preTuneSnapshotSavedAt: 1765600000000 });
  assert.equal(present.hasPreTuneSnapshot, true);
  assert.equal(present.preTuneSnapshotSavedAt, 1765600000000);
  assert.equal(present.preTuneSnapshotError, false);

  const unreadable = mod.parseAutotune({ hasPreTuneSnapshot: false, preTuneSnapshotError: true });
  assert.equal(unreadable.hasPreTuneSnapshot, false);
  assert.equal(unreadable.preTuneSnapshotError, true);

  const snaps = mod.parseAutotuneSnapshots({ snapshots: [{ model: 'Synthetic-27B', savedAt: 1765600000000, iniRevision: 'rev1' }, { model: '' }] });
  assert.deepEqual(snaps, [{ model: 'Synthetic-27B', savedAt: 1765600000000, iniRevision: 'rev1' }]);
});

test('Put-back: shows quiet row, requires confirm, locks Start/Resume while running, deduplicates double-press, re-reads after 200', async () => {
  let hasSnap = true;
  let restorePosts = 0;
  let statusGets = 0;
  let releaseRestore;
  const restoreGate = new Promise((r) => { releaseRestore = r; });

  const handler = async (rel, method, body) => {
    if (rel.startsWith('/api/models/autotune/untuned')) {
      return { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
    }
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      statusGets += 1;
      return {
        job: { id: 'j-prev', model: 'Synthetic-27B', status: 'cancelled', models: [{ model: 'Synthetic-27B', status: 'cancelled', phases: [] }] },
        history: hasSnap ? [{ at: 1765600000000, specLabel: 'q8_0', generation: 42 }] : [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['bf16', 'q8_0'],
        modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
        hasPreTuneSnapshot: hasSnap,
        ...(hasSnap ? { preTuneSnapshotSavedAt: 1765600000000 } : {}),
      };
    }
    if (rel === '/api/models/autotune/restore' && method === 'POST') {
      assert.deepEqual(body, { model: 'Synthetic-27B' });
      restorePosts += 1;
      await restoreGate;
      hasSnap = false;
      return { restored: true, model: 'Synthetic-27B', revision: 'rev-back', savedAt: 1765600000000 };
    }
    return undefined;
  };

  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-restore]'));

    // Never posts on open; quiet row names kept settings.
    assert.equal(restorePosts, 0);
    assert.match(d.w.document.querySelector('[data-autotune-restore-row]').textContent, /Your settings from before the tune are kept/);

    // Click button -> opens confirmation question without posting yet.
    await d.click(d.w.document.querySelector('[data-autotune-restore]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
    assert.equal(restorePosts, 0, 'nothing put back before confirm press');
    assert.match(d.w.document.body.textContent, /Everything set for this model since .* is replaced, also changes made by hand\. Chat pauses for a moment while the model loads again\./);

    // Same-tick double-press on "Put back" fires strictly 1 POST; while in flight, Start & Resume are locked.
    const go = d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]');
    const getsBefore = statusGets;
    await d.act(() => { go.click(); go.click(); });
    await d.waitFor(() => restorePosts === 1);
    assert.equal(d.w.document.querySelector('[data-autotune-start]').disabled, true, 'Start locked while restoring');
    assert.equal(d.w.document.querySelector('[data-autotune-resume]').disabled, true, 'Resume locked while restoring');
    assert.equal(d.w.document.querySelector('[data-autotune-restore]').disabled, true, 'Put back button busy while restoring');

    releaseRestore();
    await d.waitFor(() => (d.w.document.querySelector('[data-autotune-restore-notice]')?.textContent || '').includes('Your settings are back.'));
    assert.equal(restorePosts, 1, 'double press sent only 1 request');
    assert.ok(statusGets > getsBefore, 're-read server state after restore');
    assert.equal(d.w.document.querySelector('[data-autotune-restore-row]'), null, 'row disappears once snapshot is consumed');
  });
});

test('Put-back: failure texts stay strictly truthful for 409, 404/400, 500, and lost connection, plus unreadable and old server', async () => {
  // 1. 409 busy, 404 unchanged, 500 uncertain (+ re-read), lost connection uncertain (+ re-read)
  for (const scenario of [
    { name: '409 busy', mode: '409', expect: /Something is running on this model\. Try again when it's done\./, forbidUnchanged: true, expectReread: true },
    { name: '404 nothing saved', mode: '404', expect: /Your settings could not be put back\. Nothing was changed\./, forbidUnchanged: false, expectReread: true },
    { name: '400 invalid', mode: '400', expect: /Your settings could not be put back\. Nothing was changed\./, forbidUnchanged: false, expectReread: false },
    { name: '500 server error', mode: '500', expect: /It isn't certain whether your settings are back\. Look again in a moment\./, forbidUnchanged: true, expectReread: true },
    { name: 'lost connection', mode: 'network', expect: /It isn't certain whether your settings are back\. Look again in a moment\./, forbidUnchanged: true, expectReread: true },
  ]) {
    let statusGets = 0;
    const handler = (rel, method) => {
      if (rel.startsWith('/api/models/autotune/untuned')) return { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
      if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
        statusGets += 1;
        return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['q8_0'], hasPreTuneSnapshot: true, preTuneSnapshotSavedAt: 1765600000000 };
      }
      if (rel === '/api/models/autotune/restore' && method === 'POST') {
        if (scenario.mode === 'network') throw new TypeError('Failed to fetch');
        return json({ error: 'RAW_SERVER_DETAIL' }, Number(scenario.mode));
      }
      return undefined;
    };
    await withDom(server, { handler }, async (d) => {
      const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
      await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-restore]'));
      await d.click(d.w.document.querySelector('[data-autotune-restore]'));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
      const getsBefore = statusGets;
      await d.click(d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-restore-notice]'));
      const txt = d.w.document.querySelector('[data-autotune-restore-notice]').textContent || '';
      assert.match(txt, scenario.expect, `${scenario.name}: expected message`);
      assert.ok(!txt.includes('RAW_SERVER_DETAIL'), `${scenario.name}: never leaks raw server words`);
      if (scenario.forbidUnchanged) {
        assert.ok(!/Nothing was changed/.test(txt), `${scenario.name}: must not falsely claim nothing was changed`);
      }
      if (scenario.expectReread) {
        await d.waitFor(() => statusGets > getsBefore);
      }
    });
  }

  // 2. Unreadable snapshot shows plain notice, never restore button; old server (no fields) shows neither.
  for (const cfg of [
    { name: 'unreadable snapshot', payload: { job: null, history: [], hasPreTuneSnapshot: false, preTuneSnapshotError: true }, expectErr: true },
    { name: 'old server without snapshot fields', payload: { job: null, history: [] }, expectErr: false },
  ]) {
    const handler = (rel, method) => {
      if (rel.startsWith('/api/models/autotune/untuned')) return { models: ['Synthetic-27B'], skipped: [] };
      if (rel.startsWith('/api/models/autotune?') && method === 'GET') return cfg.payload;
      return undefined;
    };
    await withDom(server, { handler }, async (d) => {
      const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
      await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-panel]'));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-hands-off]'));
      assert.equal(d.w.document.querySelector('[data-autotune-restore-row]'), null, `${cfg.name}: no restore row`);
      assert.equal(Boolean(d.w.document.querySelector('[data-autotune-restore-error]')), cfg.expectErr, `${cfg.name}: unreadable notice`);
      assert.equal(d.w.document.querySelector('[data-autotune-kept-note]'), null, `${cfg.name}: no kept-before-start note without skipsHandTuned`);
    });
  }
});

test('Put-back: hand-tuned, draft helper, kept-before-start, resumeAutotune([]), and Tune-all naming & empty list', async () => {
  // 1. resumeAutotune([]) refuses by itself with zero network calls.
  const calls = [];
  await withDom(server, { handler: (rel, method) => { calls.push({ rel, method }); return { models: ['A'], skipped: [], skipsHandTuned: true }; } }, async (d) => {
    const api = await d.ssr('/src/v2/data/engine-api.ts');
    await assert.rejects(api.resumeAutotune([]), api.HandTunedError);
    assert.equal(calls.length, 0, 'resumeAutotune([]) refuses before touching the network');
  });

  // 2. Hand-tuned vs Draft helper copy under skipsHandTuned:true vs old server without skipsHandTuned.
  const copyCases = [
    {
      name: 'Set up by hand (guarded server)',
      scan: { models: [], skipped: [{ model: 'Synthetic-27B', reason: 'Set up by hand' }], skipsHandTuned: true },
      expect: /Auto-tune leaves this model alone\. Its settings were made by hand\./,
    },
    {
      name: 'Draft helper model (guarded server)',
      scan: { models: [], skipped: [{ model: 'Synthetic-27B', reason: 'Draft helper model' }], skipsHandTuned: true },
      expect: /This is a helper of another model\. It isn't tuned by itself\./,
    },
    {
      name: 'Old server without skipsHandTuned',
      scan: { models: ['Synthetic-27B'], skipped: [] },
      expect: /Auto-tune can't be started here right now\./,
    },
  ];
  for (const c of copyCases) {
    const handler = (rel) => {
      if (rel.startsWith('/api/models/autotune/untuned')) return c.scan;
      if (rel.startsWith('/api/models/autotune?')) return { job: null, history: [] };
      return undefined;
    };
    await withDom(server, { handler }, async (d) => {
      const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
      await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
      await d.waitFor(() => d.w.document.querySelector('[data-autotune-hands-off]'));
      assert.match(d.w.document.querySelector('[data-autotune-hands-off]').textContent, c.expect, c.name);
      assert.equal(d.w.document.querySelector('[data-autotune-start]'), null, `${c.name}: no Start button`);
    });
  }

  // 3. Tune all names the exact models from `models`, shows kept-before-start line, and empty list shows no button + exact sentence.
  let untunedList = ['Synth-Alpha', 'Synth-Beta'];
  const handler = (rel) => {
    if (rel.startsWith('/api/models/autotune/untuned')) {
      return { models: untunedList, skipped: [{ model: 'Synth-Hand', reason: 'Set up by hand' }, { model: 'Synth-Draft', reason: 'Draft helper model' }], skipsHandTuned: true };
    }
    if (rel.startsWith('/api/models/autotune?')) return { job: null, history: [] };
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synth-Alpha' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start-untuned]'));
    assert.match(d.w.document.querySelector('[data-autotune-start-controls] [data-autotune-kept-note]').textContent, /Your settings are kept first\. You can put them back here\./);
    await d.click(d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));
    const dlg = d.w.document.querySelector('[role="alertdialog"]').textContent || '';
    assert.match(dlg, /Synth-Alpha/, 'Tune all confirm names first model');
    assert.match(dlg, /Synth-Beta/, 'Tune all confirm names second model');
    assert.match(dlg, /Your settings are kept first\. You can put them back here\./);
  });

  untunedList = [];
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synth-Alpha' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-untuned-empty]'));
    assert.equal(d.w.document.querySelector('[data-autotune-start-untuned]'), null, 'empty list shows no Tune all button');
    assert.match(d.w.document.querySelector('[data-autotune-untuned-empty]').textContent, /Every model here is set up by hand or tuned already\./);
  });
});

test('Put-back: member account sees zero Auto-Tune / Put-back controls and stub enforces 403/400/409/404/500/200', async (t) => {
  // Part A: member on Engine page makes zero /api/models/autotune requests and sees no restore/tune controls.
  const memberRequests = [];
  const memHandler = (rel) => {
    memberRequests.push(rel);
    if (rel === '/api/models/installed') return [{ name: 'Synthetic-27B', loaded: true, sizeGB: 16, maxContext: 32768, labels: [] }];
    if (rel === '/api/models/auto-roles') return { roles: { fast: 'Synthetic-27B', smart: 'Synthetic-27B' } };
    if (rel === '/api/usage') return { allTime: { replies: 0, input: 0, output: 0 }, last7: { replies: 0, input: 0, output: 0 }, last30: { replies: 0, input: 0, output: 0 }, days: [], models: [], tools: [], hours: Array(24).fill(0), activeDays: 0, currentStreak: 0, longestStreak: 0 };
    if (rel === '/api/stats') return { up: true };
    return undefined;
  };
  await withDom(server, { role: 'member', handler: memHandler }, async (d) => {
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface, { defaultTab: 'autotune' }));
    await d.waitFor(() => d.w.document.querySelector('[data-engine-unified]'));
    assert.equal(d.w.document.querySelector('[data-engine-disclosure="autotune"]'), null, 'member never sees Auto-Tune disclosure');
    assert.equal(d.w.document.querySelector('[data-autotune-panel]'), null, 'member never sees Auto-Tune panel');
    assert.equal(d.w.document.querySelector('[data-autotune-restore]'), null, 'member never sees Put back button');
    assert.equal(memberRequests.filter((r) => r.startsWith('/api/models/autotune')).length, 0, 'member makes zero autotune requests');
  });

  // Part B: stand-in server enforces snapshot & restore contract (403, 400, 409, 200, 404, 500 unreadable).
  const fs = require('node:fs');
  const os = require('node:os');
  const path = require('node:path');
  const http = require('node:http');
  const stubPath = path.resolve(__dirname, '../../qa/v2-stub-server.cjs');
  delete require.cache[stubPath];
  const port = 32100 + Math.floor(Math.random() * 200);
  const dist = fs.mkdtempSync(path.join(os.tmpdir(), 'qa-stub-putback-'));
  const realCreate = http.createServer;
  let stubServer;
  http.createServer = (...a) => { stubServer = realCreate.apply(http, a); return stubServer; };
  const savedArgv = process.argv[2];
  const savedA83B = process.env.QA_A83_B;
  const savedDist = process.env.QA_DIST;
  const savedSnapErr = process.env.QA_TUNE_SNAPSHOT_ERROR;
  process.argv[2] = String(port);
  process.env.QA_DIST = dist;
  process.env.QA_A83_B = '1';
  delete process.env.QA_TUNE_SNAPSHOT_ERROR;
  const log = console.log;
  console.log = () => {};
  try {
    require(stubPath);
  } finally {
    http.createServer = realCreate;
    console.log = log;
    process.argv[2] = savedArgv;
  }
  t.after(() => {
    stubServer.close();
    stubServer.closeAllConnections?.();
    delete require.cache[stubPath];
    if (savedA83B === undefined) delete process.env.QA_A83_B; else process.env.QA_A83_B = savedA83B;
    if (savedDist === undefined) delete process.env.QA_DIST; else process.env.QA_DIST = savedDist;
    if (savedSnapErr === undefined) delete process.env.QA_TUNE_SNAPSHOT_ERROR; else process.env.QA_TUNE_SNAPSHOT_ERROR = savedSnapErr;
    fs.rmSync(dist, { recursive: true, force: true });
  });
  if (!stubServer.listening) await new Promise((r) => stubServer.once('listening', r));

  const req = (method, p, body, cookie) => new Promise((resolve, reject) => {
    const data = body ? JSON.stringify(body) : '';
    const headers = {};
    if (cookie) headers.cookie = cookie;
    if (body) { headers['content-type'] = 'application/json'; headers['content-length'] = Buffer.byteLength(data); }
    const r = http.request({ host: '127.0.0.1', port, path: p, method, headers }, (res) => {
      let d = '';
      res.on('data', (c) => { d += c; });
      res.on('end', () => resolve({ status: res.statusCode, body: d ? JSON.parse(d) : null, headers: res.headers }));
    });
    r.on('error', reject);
    if (data) r.end(data); else r.end();
  });

  const memberLogin = await req('POST', '/api/auth/login/password', { username: 'qa-member', password: 'qa-v2-password' });
  const memberCookie = (memberLogin.headers['set-cookie'] || []).map((c) => c.split(';')[0]).join('; ');
  assert.equal((await req('GET', '/api/models/autotune/snapshots', null, memberCookie)).status, 403);
  assert.equal((await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B' }, memberCookie)).status, 403);

  const adminLogin = await req('POST', '/api/auth/login/password', { username: 'qa-v2', password: 'qa-v2-password' });
  const adminCookie = (adminLogin.headers['set-cookie'] || []).map((c) => c.split(';')[0]).join('; ');

  const snaps = await req('GET', '/api/models/autotune/snapshots', null, adminCookie);
  assert.equal(snaps.status, 200);
  assert.ok(snaps.body.snapshots.some((s) => s.model === 'Synthetic-27B'));
  const st0 = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(st0.body.hasPreTuneSnapshot, true);
  assert.equal(typeof st0.body.preTuneSnapshotSavedAt, 'number');

  // Invalid / traversal model name -> 400.
  assert.equal((await req('POST', '/api/models/autotune/restore', { model: '../bad' }, adminCookie)).status, 400);

  // Running tune on model -> 409 busy.
  assert.equal((await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true }, adminCookie)).status, 202);
  assert.equal((await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B' }, adminCookie)).status, 409);
  await req('POST', '/api/models/autotune/cancel', {}, adminCookie);
  await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  await req('POST', '/api/models/autotune/clear', {}, adminCookie);

  // Unreadable snapshot -> preTuneSnapshotError:true and POST /restore returns 500.
  process.env.QA_TUNE_SNAPSHOT_ERROR = '1';
  const stErr = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(stErr.body.hasPreTuneSnapshot, false);
  assert.equal(stErr.body.preTuneSnapshotError, true);
  assert.equal((await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B' }, adminCookie)).status, 500);
  delete process.env.QA_TUNE_SNAPSHOT_ERROR;

  // Restore succeeds -> 200, clears snapshot & history; second restore -> 404.
  const ok = await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B' }, adminCookie);
  assert.equal(ok.status, 200);
  assert.equal(ok.body.restored, true);
  const stAfter = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(stAfter.body.hasPreTuneSnapshot, false);
  assert.deepEqual(stAfter.body.history, []);
  assert.equal((await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B' }, adminCookie)).status, 404);

  // Round 2 stub checks: -long snapshot listed & restorable, post-restore 503 blip, and untuned drift.
  assert.ok(snaps.body.snapshots.some((s) => s.model === 'Synthetic-27B-long'), 'stub includes -long snapshot');
  process.env.QA_TUNE_POST_RESTORE_FAIL = '1';
  const okLong = await req('POST', '/api/models/autotune/restore', { model: 'Synthetic-27B-long' }, adminCookie);
  assert.equal(okLong.status, 200);
  assert.equal(okLong.body.restored, true);
  const blip = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(blip.status, 503, 'QA_TUNE_POST_RESTORE_FAIL triggers 503 on next GET');
  delete process.env.QA_TUNE_POST_RESTORE_FAIL;
  const recovered = await req('GET', '/api/models/autotune?model=Synthetic-27B', null, adminCookie);
  assert.equal(recovered.status, 200);

  // Long start creates a -long snapshot without recreating base snapshot.
  const startLong = await req('POST', '/api/models/autotune', { model: 'Synthetic-27B', confirmPause: true, mode: 'long' }, adminCookie);
  assert.equal(startLong.status, 202);
  const snapsAfterLong = await req('GET', '/api/models/autotune/snapshots', null, adminCookie);
  assert.ok(snapsAfterLong.body.snapshots.some((s) => s.model === 'Synthetic-27B-long'), 'long start records -long snapshot');
  assert.ok(!snapsAfterLong.body.snapshots.some((s) => s.model === 'Synthetic-27B'), 'long start leaves base snapshot absent');

  // QA_TUNE_UNTUNED_DRIFT=1 drifts untuned models between reads.
  process.env.QA_TUNE_UNTUNED_DRIFT = '1';
  const u1 = await req('GET', '/api/models/autotune/untuned', null, adminCookie);
  const u2 = await req('GET', '/api/models/autotune/untuned', null, adminCookie);
  assert.deepEqual(u1.body.models, ['Synthetic-Flash']);
  assert.deepEqual(u2.body.models, ['Synthetic-Drifted']);
  delete process.env.QA_TUNE_UNTUNED_DRIFT;
});

// ── Round 2 probes turned into regression tests (B1 list drift, B2 post-200 blip & hand-edits warning, B3 long mode & longId row) ──

test('Round 2 B1 (PROBE-1): Tune untuned closes on page list change, refuses drifted server list at press, and allows same set in any order', async () => {
  // Part A: Server list drifts from ['Model-A'] to ['Model-B'] before press -> 0 POSTs, shows "The list has changed. Please look again."
  let serverUntuned = ['Model-A'];
  const posts = [];
  const handler = (rel, method, body) => {
    if (method === 'POST') posts.push({ rel, body });
    if (rel.startsWith('/api/models/autotune/untuned')) {
      return { models: serverUntuned, skipped: [], skipsHandTuned: true };
    }
    if (rel.startsWith('/api/models/autotune?')) {
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['q8_0'] };
    }
    if (rel === '/api/models/autotune' && method === 'POST') {
      return json({ id: 'j-bulk', model: 'Model-A', bulk: true, status: 'running', phase: 'kv', models: [{ model: 'Model-A', status: 'running', phases: [] }] }, 202);
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Model-A' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.click(d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));

    // Server list silently drifts to Model-B (never confirmed by the user) -> press sends 0 POSTs and warns.
    serverUntuned = ['Model-B'];
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('The list has changed. Please look again.'));
    assert.deepEqual(posts, [], 'never starts an unconfirmed drifted model');
    // Refresh after drift now shows Model-B on the page.
    await d.waitFor(() => (d.w.document.querySelector('[data-autotune-untuned]')?.textContent || '').includes('Model-B'));
  });

  // Part B: List refreshes on the page while dialog is open -> dialog closes automatically.
  serverUntuned = ['Model-A'];
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Model-A' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.click(d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));
    serverUntuned = [];
    await d.click(d.w.document.querySelector('[data-autotune-scan]'));
    await d.waitFor(() => !d.w.document.querySelector('[data-autotune-confirm-go]'));
    assert.deepEqual(posts, []);
  });

  // Part C: Same models in a different order succeeds and does not send expectedModels in POST body.
  serverUntuned = ['Model-A', 'Model-B'];
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Model-A' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.click(d.w.document.querySelector('[data-autotune-start-untuned]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));
    serverUntuned = ['Model-B', 'Model-A'];
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-untuned"]'));
    await d.waitFor(() => posts.length === 1);
    assert.deepEqual(posts[0], { rel: '/api/models/autotune', body: { untuned: true, confirmPause: true } });
  });
});

test('Round 2 B2 (PROBE-2): Put-back removes row at once on 200 even if follow-up GET fails with 503, and warns about later manual edits', async () => {
  let failGetAfterRestore = false;
  let restored = false;
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      if (failGetAfterRestore) return json({ error: 'reloading router' }, 503);
      return {
        job: null,
        history: restored ? [] : [{ at: 1765600000000, specLabel: 'q8_0', generation: 41.2 }],
        settings: { allowQ5Kv: false },
        kvCandidates: ['q8_0'],
        hasPreTuneSnapshot: !restored,
        ...(!restored ? { preTuneSnapshotSavedAt: 1765600000000 } : {}),
      };
    }
    if (rel === '/api/models/autotune/restore' && method === 'POST') {
      restored = true;
      failGetAfterRestore = true;
      return { restored: true, model: 'Synthetic-27B', revision: 'rev-back', savedAt: 1765600000000 };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-restore]'));
    await d.click(d.w.document.querySelector('[data-autotune-restore]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
    const dlg = d.w.document.querySelector('[role="alertdialog"]').textContent || '';
    assert.match(dlg, /Everything set for this model since .* is replaced, also changes made by hand\./);
    assert.match(dlg, /Chat pauses for a moment while the model loads again\./);

    await d.click(d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
    await d.waitFor(() => (d.w.document.querySelector('[data-autotune-restore-notice]')?.textContent || '').includes('Your settings are back.'));
    // Wait briefly so the failing 503 follow-up refresh settles — row must stay gone!
    await new Promise((r) => setTimeout(r, 60));
    assert.equal(d.w.document.querySelector('[data-autotune-restore-row]'), null, 'row stays gone after 200 even when follow-up GET fails 503');
  });
});

test('Round 2 B3 (PROBE-3): Long mode shows separate-version note (never keptBeforeStart), and longId snapshot gets its own restore row', async () => {
  let hasLongSnap = true;
  let failSnapsAfterRestore = false;
  const restoreBodies = [];
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
    if (rel === '/api/models/autotune/snapshots' && method === 'GET') {
      if (failSnapsAfterRestore) return json({ error: 'reloading' }, 503);
      return { snapshots: hasLongSnap ? [{ model: 'Synthetic-27B-long', savedAt: 1765600000000, iniRevision: 'rev-long' }] : [] };
    }
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return {
        job: null,
        history: [],
        longId: 'Synthetic-27B-long',
        longHistory: [],
        settings: { allowQ5Kv: false },
        kvCandidates: ['q8_0'],
        modes: { fast: { defaultSeconds: 120, maxSeconds: 1800 }, long: { defaultSeconds: 1800, maxSeconds: 1800 } },
        hasPreTuneSnapshot: false,
      };
    }
    if (rel === '/api/models/autotune/restore' && method === 'POST') {
      restoreBodies.push(body);
      hasLongSnap = false;
      failSnapsAfterRestore = true;
      return { restored: true, model: body.model, revision: 'rev-long-back', savedAt: 1765600000000 };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-restore-long-row]'));

    // Fast mode shows kept-before-start; switching to Long mode replaces it with separate-long-version note.
    assert.ok(d.w.document.querySelector('[data-autotune-start-controls] [data-autotune-kept-note]'));
    await d.click(d.w.document.querySelector('[data-autotune-mode="long"]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-long-note]'));
    assert.equal(d.w.document.querySelector('[data-autotune-start-controls] [data-autotune-kept-note]'), null, 'Long mode hides keptBeforeStart');
    assert.match(d.w.document.querySelector('[data-autotune-long-note]').textContent, /This makes a separate long version\. Your own settings stay as they are\./);

    // Long start confirm dialog also shows separate-version note, not keptBeforeStart.
    await d.click(d.w.document.querySelector('[data-autotune-start]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="start-single"]'));
    const startDlg = d.w.document.querySelector('[role="alertdialog"]').textContent || '';
    assert.match(startDlg, /This makes a separate long version\. Your own settings stay as they are\./);
    assert.ok(!/Your settings are kept first/.test(startDlg));
    await d.click(d.w.document.querySelector('[role="alertdialog"] button:not([data-autotune-confirm-go])'));
    await d.waitFor(() => !d.w.document.querySelector('[data-autotune-confirm-go]'));

    // Long-version snapshot row restores `Synthetic-27B-long` and clears immediately on 200 even if follow-up GET fails 503.
    assert.match(d.w.document.querySelector('[data-autotune-restore-long-row]').textContent, /Your settings for the long version from before the tune are kept/);
    await d.click(d.w.document.querySelector('[data-autotune-restore-long]'));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
    await d.click(d.w.document.querySelector('[data-autotune-confirm-go][data-autotune-confirm-kind="restore"]'));
    await d.waitFor(() => (d.w.document.querySelector('[data-autotune-restore-notice]')?.textContent || '').includes('Your settings are back.'));
    await new Promise((r) => setTimeout(r, 60));
    assert.deepEqual(restoreBodies, [{ model: 'Synthetic-27B-long' }]);
    assert.equal(d.w.document.querySelector('[data-autotune-restore-long-row]'), null, 'long row disappears at once and stays gone after 503 refresh');
  });
});

test('Put-back: the long version is another one now and its copies cannot be read: the old copy is neither shown nor put back', async () => {
  let longId = 'Synthetic-27B-long'; const sent = [];
  const handler = (rel, method, body) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: ['Synthetic-27B'], skipped: [], skipsHandTuned: true };
    if (rel === '/api/models/autotune/snapshots') return longId === 'Synthetic-27B-long' ? { snapshots: [{ model: longId, savedAt: 1765600000000, iniRevision: 'r' }] } : json({ error: 'reloading' }, 503);
    if (rel.startsWith('/api/models/autotune?')) return { job: null, history: [], longId, longHistory: [], settings: { allowQ5Kv: false }, kvCandidates: ['q8_0'], hasPreTuneSnapshot: false };
    if (rel === '/api/models/autotune/restore') { sent.push(body.model); longId = 'Synthetic-27B-other-long'; return json({ error: 'busy' }, 409); }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    const row = () => d.w.document.querySelector('[data-autotune-restore-long-row]');
    await d.waitFor(row); await d.click(d.w.document.querySelector('[data-autotune-restore-long]'));
    const go = await d.waitFor(() => [...d.w.document.querySelectorAll('[role=dialog] button, [role=alertdialog] button')].find((b) => b.textContent.trim() === 'Put back'));
    await d.click(go); await d.waitFor(() => sent.length === 1);
    await d.waitFor(() => !row(), { what: 'the old copy goes when the long version is another one' }); await d.settle(50);
    assert.equal(row(), null); assert.deepEqual(sent, ['Synthetic-27B-long']);
  });
});
