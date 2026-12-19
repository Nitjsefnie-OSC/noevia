'use strict';
// L43 PR 2 verification (Directive 4 + T2 review regressions):
// - Models & connections unified into one simple page (no 8 sub-tab bar, no "More:" strip, no orphan aria-controls).
// - Every existing capability remains reachable (including AgentsUsageTodayCard inside Usage).
// - Live view triggers the Engine drawer and Full live view navigates to #/engine/live — BOTH gated behind engineView (liveOn).
// - TelemetryStrip GPU fallback prefers inference GPUs, skips /api/engine/devices when !liveOn or !isAdmin.
// - Deep links work across #/engine/autotune, #/engine/memory, #/engine/usage, #/engine/downloads, #/engine/machines,
//   #/ai/who, and #/ai/models (defaultTab="ai" keeps AI providers & sign-ins open even when sub="models").
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeHandler({ engineView = true } = {}) {
  const calls = { devices: 0, machines: 0, providers: 0 };
  const handler = (rel) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { engineView, aiPane: true, aiProviders: true, agents: true }, features: [] };
    if (p === '/api/models/installed') return [
      { name: 'synth-chat-1', kind: 'chat', labels: [], loaded: true, sizeGB: 14.5, maxContext: 131072 },
      { name: 'synth-chat-2', kind: 'chat', labels: [], loaded: false, sizeGB: 5.2, maxContext: 65536 },
    ];
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'synth-chat-2', smart: 'synth-chat-1' } };
    if (p === '/api/stats') return { up: true, tokensPerSecond: 42.1, timeToFirstToken: 0.4, requestCount: 3, cpuPercent: 15, gpuPercent: null, vramGb: null, memoryGb: 8.4 };
    if (p === '/api/engine/devices') {
      calls.devices += 1;
      const GIB = 1024 ** 3;
      return {
        measuredAt: new Date().toISOString(),
        activity: [{ model: 'synth-chat-1', machineId: 'engine', state: 'busy', tokensPerSecond: 42.1 }],
        machines: [{
          machineId: 'engine', kind: 'engine', name: 'Synthetic Engine', source: 'local', windowMs: 500,
          devices: [
            { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', inference: true, utilPct: 57, memUsedBytes: 10 * GIB, memTotalBytes: 16 * GIB },
            { id: 'igpu0', kind: 'igpu', name: 'Other iGPU', inference: false, utilPct: 91, memUsedBytes: 1 * GIB, memTotalBytes: 8 * GIB },
            { id: 'cpu', kind: 'cpu', name: null, utilPct: 19 },
            { id: 'ram', kind: 'ram', name: null, memUsedBytes: 16 * GIB, memTotalBytes: 64 * GIB },
          ],
        }],
      };
    }
    if (p === '/api/models/machines') { calls.machines += 1; return { machines: [{ id: 'engine', name: 'Synthetic Engine', services: ['llama'] }], services: [], health: { services: {}, machines: { engine: 'up' } } }; }
    if (p === '/api/providers') { calls.providers += 1; return { providers: [] }; }
    if (p === '/api/providers/status') return { providers: [] };
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/routing-mode') return { enabled: true, mode: 'local', storedMode: 'local', allowed: ['local', 'hybrid', 'cloud'], whenSensitive: 'ask' };
    if (p === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free: 200e9 } } };
    if (p === '/api/model-manager/downloads') return { jobs: [] };
    if (p === '/api/model-manager/sections') return { unregistered: [] };
    if (p === '/api/models/capabilities') return { kind: 'llamacpp', enabled: true, admin: true, routing: true, load: true, unload: true, download: true, deleteCached: true, presets: true, autotune: true, modelManagement: true };
    if (p === '/api/models/inference-budget') return { budgetGib: 32, source: 'deployment', defaultGib: 32, minGib: 4, maxGib: 64 };
    if (p === '/api/models/idle-unload') return { idleMinutes: 15, applied: true };
    if (p === '/api/models/autotune') return { model: 'synth-chat-1', runs: [] };
    if (p === '/api/models/autotune/queue') return { jobs: [] };
    if (p === '/api/agents/home') return { agents: [], recent: [], pendingApprovals: 0 };
    if (p === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 100000, usedToday: 12500, runTokenCap: 50000, maxRunSecs: 300 };
    if (p === '/api/usage') return { days: [], allTime: { input: 100, output: 50, replies: 2 }, last7: { input: 100, output: 50, replies: 2 }, last30: { input: 100, output: 50, replies: 2 }, activeDays: 1 };
    return undefined;
  };
  return { handler, calls };
}

async function mountEngine(d, { defaultTab, setEngineDrawerOpen } = {}) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const shell = {
    isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen: () => {},
    openHistory: () => {}, openSettings: () => {}, layout: { preset: 'standard', rail: [], agentRail: [], agentRecent: [] }, setLayout: () => {},
    ...(setEngineDrawerOpen ? { setEngineDrawerOpen } : {}),
  };
  await d.mount(
    d.React.createElement(
      AgentsAvailabilityOverride,
      { value: { available: true, settled: true } },
      d.React.createElement(
        ShellContext.Provider,
        { value: shell },
        d.React.createElement(EngineSurface, defaultTab ? { defaultTab } : undefined),
      ),
    ),
  );
  await d.waitFor(() => d.q('[data-engine-unified]'), { what: 'unified Engine page' });
  await d.settle(150);
}

test('L43 D4: unified Models & connections page eliminates 8 sub-tabs, has no orphan aria-controls, keeps every capability & Full live view reachable, and prefers inference GPU', async () => {
  const { handler, calls } = makeHandler({ engineView: true });
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    let drawerOpened = false;
    await mountEngine(d, { setEngineDrawerOpen: (v) => { drawerOpened = v; } });

    // No 8 sub-tabs and zero orphan aria-controls while collapsed
    assert.equal(d.q('[data-engine-pill-tabs]'), null, 'no pill tab bar');
    assert.equal(d.qa('[data-more]').length, 0, 'no More sub-tabs');
    for (const el of d.qa('[aria-controls]')) {
      assert.ok(d.w.document.getElementById(el.getAttribute('aria-controls')), `orphan aria-controls on ${el.outerHTML}`);
    }

    // GPU fallback prefers inference GPU (57%, NOT non-inference iGPU 91%)
    await d.waitFor(() => /57%/.test(d.text()), { what: 'GPU 57% from inference GPU fallback', timeout: 3000 });
    assert.doesNotMatch(d.text(), /91%/, 'non-inference GPU must not override inference GPU');
    assert.doesNotMatch(d.text(), /GPU: not measured yet/, 'no longer stuck on GPU: not measured yet');

    // Live view opens drawer AND Full live view navigates to #/engine/live
    const liveBtn = d.q('[data-engine-open-live]');
    const fullLiveBtn = d.q('[data-engine-open-full-live]');
    assert.ok(liveBtn, 'Live view button present when engineView is on');
    assert.ok(fullLiveBtn, 'Full live view button present when engineView is on');
    await d.click(liveBtn);
    assert.equal(drawerOpened, true, 'clicking Live view opens Engine drawer');

    // Deduplicated fetches: only 1 /api/models/machines and 1 /api/providers call on #/engine load
    assert.equal(calls.machines, 1, 'no duplicate /api/models/machines fetch on #/engine load');
    assert.equal(calls.providers, 1, 'no duplicate /api/providers fetch on #/engine load');

    // Core sections directly visible
    assert.ok(d.q('[data-engine-section="models"]'), 'Models section rendered');
    assert.ok(d.q('[data-engine-section="connections"]'), 'Connections section rendered');
    assert.match(d.text(), /synth-chat-1/, 'installed model listed');

    // Inline Get a model + advanced disclosures expand cleanly with valid aria-controls
    assert.equal(d.q('[data-engine-get-panel]'), null, 'Get a model collapsed by default');
    await d.click(d.q('[data-engine-toggle="get"]'));
    await d.waitFor(() => d.q('[data-engine-get-panel]'), { what: 'Get a model panel opened' });

    for (const id of ['ai', 'autotune', 'memory', 'usage']) {
      const btn = d.q(`[data-engine-toggle="${id}"]`);
      assert.ok(btn, `${id} disclosure button present`);
      assert.equal(btn.getAttribute('aria-expanded'), 'false', `${id} starts collapsed`);
      assert.equal(btn.getAttribute('aria-controls'), null, `${id} has no orphan aria-controls while collapsed`);
      await d.click(btn);
      assert.equal(btn.getAttribute('aria-expanded'), 'true', `${id} expands on click`);
      assert.ok(d.w.document.getElementById(btn.getAttribute('aria-controls')), `${id} aria-controls resolves while open`);
    }
    assert.ok(d.q('[data-engine-ai-tab]'), 'AI providers section reachable inside unified page');
    await d.waitFor(() => d.q('[data-models-agent-usage]'), { what: 'AgentsUsageTodayCard inside Usage disclosure', timeout: 3000 });

    // Full live view navigates to #/engine/live
    await d.click(fullLiveBtn);
    await d.waitFor(() => d.w.location.hash === '#/engine/live', { what: 'Full live view navigates to #/engine/live' });
  });
});

test('L43 D4: openLive & Full live view are gated behind engineView even when ShellContext provides setEngineDrawerOpen, and devices fallback is skipped when off', async () => {
  const { handler, calls } = makeHandler({ engineView: false });
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d, { setEngineDrawerOpen: () => {} });
    assert.equal(d.q('[data-engine-open-live]'), null, 'Live view hidden when engineView is false');
    assert.equal(d.q('[data-engine-open-full-live]'), null, 'Full live view hidden when engineView is false');
    assert.equal(calls.devices, 0, '/api/engine/devices not requested when engineView is false');
  });
});

test('L43 D4: deep links expand target sections and #/ai/models keeps AI providers & sign-ins open (defaultTab wins over sub)', async () => {
  const { handler } = makeHandler({ engineView: true });

  // #/ai/models and #/ai/who with defaultTab="ai" MUST keep AI providers open
  for (const hash of ['#/ai/models', '#/ai/who']) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await mountEngine(d, { defaultTab: 'ai' });
      assert.equal(d.q('[data-engine-toggle="ai"]').getAttribute('aria-expanded'), 'true', `${hash}: AI disclosure stays open`);
      assert.ok(d.q('[data-engine-ai-tab]'), `${hash}: AiSurface mounted`);
    });
  }

  // #/engine/downloads -> Get a model; #/engine/autotune, #/engine/memory, #/engine/usage -> matching disclosures; #/engine/machines -> Connections
  const cases = [
    ['#/engine/downloads', (d) => !!d.q('[data-engine-get-panel]')],
    ['#/engine/machines', (d) => !!d.q('[data-engine-section="connections"]')],
    ['#/engine/autotune', (d) => d.q('[data-engine-toggle="autotune"]').getAttribute('aria-expanded') === 'true'],
    ['#/engine/memory', (d) => d.q('[data-engine-toggle="memory"]').getAttribute('aria-expanded') === 'true'],
    ['#/engine/usage', (d) => d.q('[data-engine-toggle="usage"]').getAttribute('aria-expanded') === 'true'],
  ];
  for (const [hash, check] of cases) {
    await withDom(server, { role: 'admin', hash, handler }, async (d) => {
      await mountEngine(d);
      assert.equal(check(d), true, `${hash}: deep link opened expected section`);
    });
  }
});

test('L43 D4: non-admin member sees Models, Connections, and Usage without admin-only controls or admin devices fallback', async () => {
  const { handler, calls } = makeHandler({ engineView: true });
  await withDom(server, { role: 'member', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d);
    assert.ok(d.q('[data-engine-section="models"]'));
    assert.ok(d.q('[data-engine-section="connections"]'));
    assert.ok(d.q('[data-engine-toggle="usage"]'));
    assert.equal(d.q('[data-engine-toggle="get"]'), null, 'Get a model hidden for member');
    assert.equal(d.q('[data-engine-toggle="autotune"]'), null, 'Auto-tune hidden for member');
    assert.equal(d.q('[data-engine-toggle="memory"]'), null, 'Memory & idle hidden for member');
    assert.equal(calls.devices, 0, '/api/engine/devices fallback skipped for non-admin member');
  });
});
