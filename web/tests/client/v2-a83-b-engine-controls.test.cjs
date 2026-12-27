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
      return { models: ['Synthetic-8B'], skipped: [{ model: 'Synthetic-Embed', reason: 'Not a configured chat model' }] };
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

test('Item 9: Auto-Tune settings always display server-returned state, not optimistically clicked value', async () => {
  const handler = (rel, method) => {
    if (rel.startsWith('/api/models/autotune/untuned')) return { models: [], skipped: [] };
    if (rel.startsWith('/api/models/autotune?') && method === 'GET') {
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
    }
    if (rel === '/api/models/autotune/settings' && method === 'POST') {
      // Server returns false despite client requesting true -> UI must reflect server truth.
      return { job: null, history: [], settings: { allowQ5Kv: false }, kvCandidates: ['bf16', 'q8_0'] };
    }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { EngineAutoTune } = await d.ssr('/src/v2/surfaces/EngineAutoTune.tsx');
    await d.mount(d.React.createElement(EngineAutoTune, { model: 'Synthetic-27B' }));
    await d.waitFor(() => d.w.document.querySelector('[data-autotune-q5]'));
    await d.click(d.w.document.querySelector('[data-autotune-q5]'));
    await d.waitFor(() => (d.w.document.body.textContent || '').includes('Setting saved.'));
    assert.equal(d.w.document.querySelector('[data-autotune-q5]').checked, false, 'reflects server returned false');
  });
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
