'use strict';
// L43 PR 1 verification:
// - Directive 1: single top mode row (Agents | Chat | Diary | Make); zero duplicate second row.
// - Directive 2: sidebar waveform/activity icon removed; single top-right Engine entry.
// - Directive 3: clicking top-right Engine pill opens right-side pop-out drawer over current page
//   (bottom sheet on phone) with live hardware/inference animation (real GPU/VRAM/CPU/RAM/storage/tok/s/context),
//   quick model settings (active/default model picker, load/unload, reasoning effort, auto-route vs pin),
//   bottom "Model settings" button to #/engine, and Esc close.
// - Directive 5: switching to Hermes or n8n auto-collapses the Noevia left sidebar; returning to noevia restores it.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function makeState() {
  return {
    routingDefault: 'auto',
    reasoningDefault: 'default',
    roles: { fast: 'synth-chat-a', smart: 'synth-chat-a', code: '', creative: '', vision: '' },
    models: [
      { name: 'synth-chat-a', kind: 'chat', labels: [], loaded: true, sizeGB: 14.2, maxContext: 131072 },
      { name: 'synth-chat-b', kind: 'chat', labels: [], loaded: false, sizeGB: 6.4, maxContext: 65536 },
    ],
    calls: [],
  };
}

function makeHandler(st) {
  const GIB = 1024 ** 3;
  return (rel, method = 'GET', rawBody = null) => {
    const body = rawBody ? (typeof rawBody === 'string' ? JSON.parse(rawBody) : rawBody) : null;
    if (rel === '/api/workspace') return { projects: [], freeChats: [{ id: 'c1', title: 'Synthetic chat', updatedAt: 2, createdAt: 1 }] };
    if (rel === '/api/features') return { flags: { agents: true, diary: true, engineView: true, workspaceHermes: true, workspaceN8n: true }, features: [] };
    if (rel.startsWith('/api/agents/summary')) return { needsYou: 0, unread: 0, running: 0, since: Date.now(), away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'Noevia', status: 'idle', last: null } };
    if (rel.startsWith('/api/agents/feed')) return { items: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [] };
    if (rel.startsWith('/api/health')) return { inferenceUp: true, diaryUp: true };
    if (rel === '/app/hermes/api/health' || rel === '/app/hermes/' || rel === '/app/n8n/healthz' || rel === '/app/n8n/') return { ok: true };
    if (rel.startsWith('/api/stats')) {
      return {
        up: true, tokensPerSecond: 47.3, timeToFirstToken: 0.3,
        inputTokens: 1200, outputTokens: 848, inputTokensTotal: 4000, outputTokensTotal: 2000,
        requestCount: 4, cpuPercent: 18, gpuPercent: null, vramGb: null, memoryGb: 9.4,
      };
    }
    if (rel.startsWith('/api/engine/devices')) {
      return {
        measuredAt: new Date().toISOString(),
        activity: [{ model: 'synth-chat-a', machineId: 'engine', state: 'busy', tokensPerSecond: 47.3 }],
        machines: [{
          machineId: 'engine', kind: 'engine', name: 'Synthetic Engine', source: 'local', windowMs: 500,
          devices: [
            { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU 0', utilPct: 68, memUsedBytes: 12 * GIB, memTotalBytes: 16 * GIB, tempC: 54, powerW: 62, clockMhz: 2100 },
            { id: 'cpu', kind: 'cpu', name: null, utilPct: 24, tempC: 49 },
            { id: 'ram', kind: 'ram', name: null, memUsedBytes: 22 * GIB, memTotalBytes: 64 * GIB },
          ],
        }],
      };
    }
    if (rel.startsWith('/api/engine/placement')) {
      return { version: '1', models: [{ model: 'synth-chat-a', machineId: 'engine', source: 'measured', parts: [{ deviceId: 'gpu0', weightsBytes: 10 * GIB, kvBytes: 2 * GIB, computeBytes: 0 }] }] };
    }
    if (rel.startsWith('/api/model-manager/overview')) {
      return { modelsDir: { path: '/models', disk: { free: 250 * GIB } } };
    }
    if (rel.startsWith('/api/models/machines')) {
      return { machines: [{ id: 'engine', name: 'Synthetic Engine', services: ['llama'] }] };
    }
    if (rel === '/api/models/installed') return st.models;
    if (rel === '/api/models/load' && method === 'POST') {
      st.calls.push(['load', body.name]);
      const m = st.models.find((x) => x.name === body.name);
      if (m) m.loaded = true;
      return { ok: true };
    }
    if (rel === '/api/models/unload' && method === 'POST') {
      st.calls.push(['unload', body.name]);
      const m = st.models.find((x) => x.name === body.name);
      if (m) m.loaded = false;
      return { ok: true };
    }
    if (rel === '/api/auto-roles') {
      if (method === 'PUT') {
        st.calls.push(['auto-roles', body]);
        st.roles = { ...st.roles, ...body };
        return { configured: true };
      }
      return { configured: true, roles: st.roles };
    }
    if (rel === '/api/routing-default') {
      if (method === 'PUT') {
        st.calls.push(['routing-default', body.routing]);
        st.routingDefault = body.routing;
        return { routing: st.routingDefault, updated: 0 };
      }
      return { routing: st.routingDefault };
    }
    if (rel.startsWith('/api/reasoning-settings')) {
      if (method === 'PUT') {
        st.calls.push(['reasoning-settings', body.default]);
        st.reasoningDefault = body.default;
        return { default: st.reasoningDefault, effort: st.reasoningDefault, mode: 'real', admin: true };
      }
      return { default: st.reasoningDefault, effort: st.reasoningDefault, mode: 'real', admin: true };
    }
    return undefined;
  };
}

async function mountShell(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/v2/data/engine-devices-stream.ts')).resetDevicesStream();
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(200);
}

test('L43 D1+D2+D3: single top mode row with Make, no sidebar waveform icon, right Engine drawer with real stats + quick controls + Model settings button', async () => {
  const st = makeState();
  await withDom(server, { role: 'admin', hash: '#/chat', handler: makeHandler(st) }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.layout', JSON.stringify({ preset: 'simple' }));
    await mountShell(d);

    // Directive 1: single mode bar with Make, zero duplicate second row
    await d.waitFor(() => d.qa('.mode-switch button').length === 4, { what: '4-segment top mode switch' });
    assert.deepEqual(d.qa('.mode-switch button').map((b) => b.textContent.trim()), ['Agents', 'Chat', 'Diary', 'Make']);
    assert.equal(d.q('[data-simple-bar]'), null, 'second mode row is deleted');

    // Directive 2: no waveform icon in sidebar header; single top-right Engine entry
    assert.equal(d.q('[data-live-panel-toggle]'), null, 'sidebar waveform toggle removed');
    assert.equal(d.qa('[data-engine-entry] button').length, 1, 'single Engine entry in top right');

    // Directive 3: clicking top-right pill opens drawer OVER current page (no navigation away)
    await d.click(d.q('[data-engine-entry] button'));
    const drawer = await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'Engine drawer opened', timeout: 3000 });
    assert.equal(d.w.location.hash, '#/chat', 'opening drawer stays on current page');

    // Real telemetry rendered from /api/engine/devices + /api/stats (even though stats.gpuPercent was null!)
    await d.waitFor(() => /68%/.test(drawer.querySelector('[data-metric="gpu"]')?.textContent || '') && drawer.querySelector('[data-drawer-model-picker]') && /2K/.test(drawer.querySelector('[data-metric="context"]')?.textContent || ''), { what: 'GPU 68%, model list, and context loaded', timeout: 3000 });
    assert.match(drawer.querySelector('[data-metric="vram"]').textContent, /12.*16/, 'VRAM real bytes shown');
    assert.match(drawer.querySelector('[data-metric="cpu"]').textContent, /24%/, 'CPU real pct shown');
    assert.match(drawer.querySelector('[data-metric="ram"]').textContent, /22.*64/, 'RAM real bytes shown');
    assert.match(drawer.querySelector('[data-metric="toks"]').textContent, /47\.3/, 'tok/s real figure shown');
    assert.match(drawer.querySelector('[data-metric="context"]').textContent, /2K \/ 128K/, 'context use shown');
    assert.match(drawer.querySelector('[data-metric="storage"]').textContent, /14\.2.*250/, 'model storage shown');
    assert.ok(drawer.querySelector('[data-engine-animation]'), 'live silicon inference animation present');

    // Quick model settings: Auto-route -> Pin
    await d.click(drawer.querySelector('[data-routing-option="manual"]'));
    await d.settle(100);
    assert.ok(st.calls.some(([k, v]) => k === 'routing-default' && v === 'manual'), 'PUT /api/routing-default called');

    // Quick model settings: Reasoning effort -> High
    await d.click(drawer.querySelector('[data-effort-option="high"]'));
    await d.settle(100);
    assert.ok(st.calls.some(([k, v]) => k === 'reasoning-settings' && v === 'high'), 'PUT /api/reasoning-settings called');

    // Quick model settings: Unload loaded model
    const unloadBtn = drawer.querySelector('[data-drawer-load-toggle="unload"]');
    assert.ok(unloadBtn, 'Unload button shown for loaded model');
    await d.click(unloadBtn);
    await d.settle(150);
    assert.ok(st.calls.some(([k, v]) => k === 'unload' && v === 'synth-chat-a'), 'POST /api/models/unload called');

    // Quick model settings: Pick another model -> updates auto-roles
    const picker = drawer.querySelector('[data-drawer-model-picker]');
    await d.act(async () => {
      Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(picker, 'synth-chat-b');
      picker.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    });
    await d.settle(150);
    assert.ok(st.calls.some(([k, v]) => k === 'auto-roles' && v.fast === 'synth-chat-b'), 'PUT /api/auto-roles called');

    // Bottom "Model settings" button closes drawer and navigates to #/engine
    await d.click(drawer.querySelector('[data-engine-drawer-settings]'));
    await d.settle(150);
    assert.equal(d.w.location.hash, '#/engine', 'Model settings button opens full Models & connections page');
    assert.equal(d.q('[data-engine-drawer]'), null, 'drawer closes after opening Model settings');
  });
});

test('L43 D5: Hermes and n8n auto-collapse the Noevia left sidebar; returning to noevia restores it', async () => {
  const st = makeState();
  await withDom(server, { role: 'admin', hash: '#/chat', handler: makeHandler(st) }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('nav.side'), { what: 'Noevia sidebar' });
    assert.ok(!d.q('nav.side').classList.contains('collapsed'), 'Noevia sidebar starts expanded');

    // Switch to Hermes -> sidebar auto-collapses
    d.w.location.hash = '#/workspace/hermes';
    await d.settle(200);
    assert.ok(d.q('nav.side').classList.contains('collapsed'), 'Hermes auto-collapses Noevia sidebar');
    assert.equal(d.qa('[data-engine-entry] button').length, 1, 'Engine pill remains reachable in Hermes workspace');

    // Switch to n8n -> stays collapsed
    d.w.location.hash = '#/workspace/n8n';
    await d.settle(200);
    assert.ok(d.q('nav.side').classList.contains('collapsed'), 'n8n keeps Noevia sidebar collapsed');

    // Return to Noevia -> sidebar restores to expanded
    d.w.location.hash = '#/chat';
    await d.settle(200);
    assert.ok(!d.q('nav.side').classList.contains('collapsed'), 'Returning to noevia restores expanded sidebar');
  });
});
