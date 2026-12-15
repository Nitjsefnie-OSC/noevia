'use strict';
// L43 PR 2 verification (Directive 4):
// - Models & connections unified into one simple page (no 8 sub-tab bar, no "More:" strip).
// - Every existing capability remains reachable: Models, Get a model, Connections, AI providers, Auto-tune, Memory & idle, Usage.
// - Live view triggers the Engine drawer when available (and falls back cleanly otherwise).
// - TelemetryStrip falls back to /api/engine/devices when /api/stats has gpuPercent: null.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function handler(rel) {
  const p = rel.split('?')[0];
  if (p === '/api/features') return { flags: { engineView: true, aiPane: true, aiProviders: true }, features: [] };
  if (p === '/api/models/installed') return [
    { name: 'synth-chat-1', kind: 'chat', labels: [], loaded: true, sizeGB: 14.5, maxContext: 131072 },
    { name: 'synth-chat-2', kind: 'chat', labels: [], loaded: false, sizeGB: 5.2, maxContext: 65536 },
  ];
  if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'synth-chat-1', smart: 'synth-chat-1' } };
  if (p === '/api/stats') return { up: true, tokensPerSecond: 42.1, timeToFirstToken: 0.4, requestCount: 3, cpuPercent: 15, gpuPercent: null, vramGb: null, memoryGb: 8.4 };
  if (p === '/api/engine/devices') {
    const GIB = 1024 ** 3;
    return {
      measuredAt: new Date().toISOString(),
      activity: [{ model: 'synth-chat-1', machineId: 'engine', state: 'busy', tokensPerSecond: 42.1 }],
      machines: [{
        machineId: 'engine', kind: 'engine', name: 'Synthetic Engine', source: 'local', windowMs: 500,
        devices: [
          { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU', utilPct: 57, memUsedBytes: 10 * GIB, memTotalBytes: 16 * GIB },
          { id: 'cpu', kind: 'cpu', name: null, utilPct: 19 },
          { id: 'ram', kind: 'ram', name: null, memUsedBytes: 16 * GIB, memTotalBytes: 64 * GIB },
        ],
      }],
    };
  }
  if (p === '/api/models/machines') return { machines: [{ id: 'engine', name: 'Synthetic Engine', services: ['llama'] }], services: [], health: { services: {}, machines: { engine: 'up' } } };
  if (p === '/api/providers') return { providers: [] };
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
}

test('L43 D4: unified Models & connections page eliminates 8 sub-tabs, keeps every capability reachable, opens Live drawer, and resolves GPU fallback', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
    let drawerOpened = false;
    const shell = {
      isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen: () => {},
      openHistory: () => {}, openSettings: () => {}, layout: { preset: 'standard', rail: [], agentRail: [], agentRecent: [] }, setLayout: () => {},
      setEngineDrawerOpen: (v) => { drawerOpened = v; },
    };
    await d.mount(d.React.createElement(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, d.React.createElement(ShellContext.Provider, { value: shell }, d.React.createElement(EngineSurface))));
    await d.waitFor(() => d.q('[data-engine-unified]'), { what: 'unified Engine page' });
    await d.settle(200);

    // No 8 sub-tabs
    assert.equal(d.q('[data-engine-pill-tabs]'), null, 'no pill tab bar');
    assert.equal(d.qa('[data-more]').length, 0, 'no More sub-tabs');

    // GPU fallback from /api/engine/devices works when /api/stats gpuPercent is null
    await d.waitFor(() => /57%/.test(d.text()), { what: 'GPU 57% from devices fallback', timeout: 3000 });
    assert.doesNotMatch(d.text(), /GPU: not measured yet/, 'no longer stuck on GPU: not measured yet');

    // Live view button opens Engine drawer
    const liveBtn = d.q('[data-engine-open-live]');
    assert.ok(liveBtn, 'Live view button present');
    await d.click(liveBtn);
    assert.equal(drawerOpened, true, 'clicking Live view opens Engine drawer');

    // Core sections directly visible
    assert.ok(d.q('[data-engine-section="models"]'), 'Models section rendered');
    assert.ok(d.q('[data-engine-section="connections"]'), 'Connections section rendered');
    assert.match(d.text(), /synth-chat-1/, 'installed model listed');

    // Inline Get a model expands cleanly
    assert.equal(d.q('[data-engine-get-panel]'), null, 'Get a model collapsed by default');
    await d.click(d.q('[data-engine-toggle="get"]'));
    await d.waitFor(() => d.q('[data-engine-get-panel]'), { what: 'Get a model panel opened' });

    // Advanced disclosures expand cleanly
    for (const id of ['ai', 'autotune', 'memory', 'usage']) {
      const btn = d.q(`[data-engine-toggle="${id}"]`);
      assert.ok(btn, `${id} disclosure button present`);
      assert.equal(btn.getAttribute('aria-expanded'), 'false', `${id} starts collapsed`);
      await d.click(btn);
      assert.equal(btn.getAttribute('aria-expanded'), 'true', `${id} expands on click`);
    }
    assert.ok(d.q('[data-engine-ai-tab]'), 'AI providers section reachable inside unified page');
    await d.waitFor(() => d.q('[data-models-agent-usage]'), { what: 'AgentsUsageTodayCard inside Usage disclosure', timeout: 3000 });
  });
});

test('L43 D4: non-admin member sees Models, Connections, and Usage without admin-only controls', async () => {
  await withDom(server, { role: 'member', hash: '#/engine', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.waitFor(() => d.q('[data-engine-unified]'), { what: 'unified Engine page for member' });
    await d.settle(150);

    assert.ok(d.q('[data-engine-section="models"]'));
    assert.ok(d.q('[data-engine-section="connections"]'));
    assert.ok(d.q('[data-engine-toggle="usage"]'));
    assert.equal(d.q('[data-engine-toggle="get"]'), null, 'Get a model hidden for member');
    assert.equal(d.q('[data-engine-toggle="autotune"]'), null, 'Auto-tune hidden for member');
    assert.equal(d.q('[data-engine-toggle="memory"]'), null, 'Memory & idle hidden for member');
  });
});
