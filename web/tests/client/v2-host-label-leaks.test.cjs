'use strict';
// Regression tests for host/machine/provider label leaks when noevia-rs #806 splits "local" into
// built-in web (kind: "server") + engine (kind: "engine", engineHost: true, merged or standalone)
// with NOEVIA_ENGINE_ADDRESS=http://10.250.0.133:18000.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

async function resetCaches(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
}

// (a) New server with NOEVIA_ENGINE_ADDRESS=http://10.250.0.133:18000 matching an added MODELHOST record.
const PAYLOAD_A = () => ({
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: null, services: ['embedding', 'decision', 'sensitivity'] },
    { id: 'modelhost', builtIn: true, kind: 'engine', engineHost: true, name: 'MODELHOST', address: 'http://10.250.0.133', hostname: 'modelhost', services: ['chatFast', 'chatSmart', 'chatCode', 'chatCreative', 'vision', 'reranker', 'ocr', 'documents'] },
  ],
  services: [
    { id: 'chatFast', mode: 'chat', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-chat-fast' },
    { id: 'chatSmart', mode: 'chat', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-chat-big' },
    { id: 'chatCode', mode: 'chat', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-chat-big' },
    { id: 'chatCreative', mode: 'chat', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-chat-big' },
    { id: 'vision', mode: 'chat', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-vision' },
    { id: 'decision', mode: 'deployment', machine: 'web', host: 'web', where: null, model: 'synth-router' },
    { id: 'sensitivity', mode: 'deployment', machine: 'web', host: 'web', where: null, model: 'synth-router' },
    { id: 'embedding', mode: 'reindex', machine: 'web', host: 'web', where: null, model: 'synth-embed' },
    { id: 'reranker', mode: 'deployment', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', model: 'synth-rerank' },
    { id: 'ocr', mode: 'deployment', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', enabled: true },
    { id: 'documents', mode: 'deployment', machine: 'modelhost', host: 'modelhost', where: '10.250.0.133', enabled: true },
  ],
  health: { services: {}, machines: { web: 'up', modelhost: 'up' } },
});

// (b) New server with NOEVIA_ENGINE_ADDRESS=http://10.250.0.133:18000 and NO added machine record.
const PAYLOAD_B = () => ({
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: null, services: ['embedding', 'decision', 'sensitivity'] },
    { id: 'engine', builtIn: true, kind: 'engine', engineHost: true, name: 'MODELHOST', address: 'http://10.250.0.133:18000', hostname: 'modelhost', services: ['chatFast', 'chatSmart', 'chatCode', 'chatCreative', 'vision', 'reranker', 'ocr', 'documents'] },
  ],
  services: [
    { id: 'chatFast', mode: 'chat', machine: 'engine', host: 'engine', where: '10.250.0.133', model: 'synth-chat-fast' },
    { id: 'chatSmart', mode: 'chat', machine: 'engine', host: 'engine', where: '10.250.0.133', model: 'synth-chat-big' },
    { id: 'decision', mode: 'deployment', machine: 'web', host: 'web', where: null, model: 'synth-router' },
    { id: 'embedding', mode: 'reindex', machine: 'web', host: 'web', where: null, model: 'synth-embed' },
  ],
  health: { services: {}, machines: { web: 'up', engine: 'up' } },
});

// (c) Old server (no host/where, built-in machine name null, id 'local').
const PAYLOAD_C = () => ({
  machines: [{ id: 'local', builtIn: true, name: null, address: null, services: ['chatFast', 'chatSmart', 'embedding', 'decision'] }],
  services: [
    { id: 'chatFast', mode: 'chat', machine: 'local' },
    { id: 'chatSmart', mode: 'chat', machine: 'local' },
    { id: 'embedding', mode: 'reindex', machine: 'local' },
    { id: 'decision', mode: 'deployment', machine: 'local' },
  ],
  health: { services: {}, machines: { local: 'up' } },
});

const MODELS = () => [
  { name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: false, kind: 'chat', chatCapable: true, servable: true },
  { name: 'synth-chat-fast', sizeGB: 9.4, loaded: false, labels: [], maxContext: 65536, suggested: false, kind: 'chat', chatCapable: true, servable: true },
  { name: 'synth-router', sizeGB: 1.2, loaded: false, labels: [], maxContext: 8192, suggested: false, kind: 'decision', chatCapable: false, servable: false },
];
const STATS = { up: true, tokensPerSecond: 41.2, timeToFirstToken: 0.4, requestCount: 7, cpuPercent: 10, gpuPercent: 50, vramGb: 21.6, memoryGb: 30 };
const DEVICES = {
  measuredAt: '2026-12-02T00:00:00Z',
  machines: [
    { machineId: 'server', name: 'This server', kind: 'server', source: 'local', reason: null, devices: [{ id: 'ram', kind: 'ram', name: 'RAM', memUsedBytes: 1e9, memTotalBytes: 4e9 }] },
  ],
};

function makeHandler(machinesPayload) {
  const project = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [], routing: 'manual', model: 'synth-chat-big', createdAt: 1, updatedAt: 1 };
  return (rel) => {
    const path = rel.split('?')[0];
    if (path === '/api/features') return { flags: { engineView: true } };
    if (path === '/api/models/installed') return MODELS();
    if (path === '/api/auto-roles') return { configured: true, roles: { fast: 'synth-chat-fast', smart: 'synth-chat-big' }, machineModels: [] };
    if (path === '/api/stats') return STATS;
    if (path === '/api/models/machines') return machinesPayload();
    if (path === '/api/models/inference-budget') return { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96 };
    if (path === '/api/models/assignments') return { admin: true, services: [{ id: 'embedding', model: 'synth-embed', state: 'active', canChange: false }, { id: 'decision', model: 'synth-router', state: 'active', canChange: false }] };
    if (path === '/api/engine/devices') return DEVICES;
    if (path === '/api/engine/placement') return json({ error: 'off' }, 404);
    if (path === '/api/providers') return { providers: [{ id: 'default', label: 'Local inference', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, managed: true }, { id: 'openai', label: 'My OpenAI', baseUrl: 'https://api.openai.com/v1', defaultModel: 'gpt-x' }] };
    if (path === '/api/routing-mode') return { enabled: true, mode: 'local' };
    if (path === '/api/workspace') return { projects: [project], freeChats: [] };
    if (path === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    return undefined;
  };
}

test('machines-view: engineHostName resolves MODELHOST from kind=engine/engineHost=true even without chat services, and returns null on old server', async () => {
  const mv = await server.ssrLoadModule('/src/v2/lib/machines-view.ts');
  const aNoSvc = { ...PAYLOAD_A(), services: [] };
  const bNoSvc = { ...PAYLOAD_B(), services: [] };
  assert.equal(mv.engineHostName(aNoSvc), 'MODELHOST', '(a) resolves MODELHOST without needing chat services');
  assert.equal(mv.engineHostName(bNoSvc), 'MODELHOST', '(b) resolves MODELHOST without needing chat services');
  assert.equal(mv.engineHostName(PAYLOAD_C()), null, '(c) old server with null name returns null');
});

for (const [label, mkPayload, engineId] of [
  ['(a) merged MODELHOST', PAYLOAD_A, 'modelhost'],
  ['(b) standalone engine', PAYLOAD_B, 'engine'],
]) {
  test(`EngineLive ${label}: MODELHOST owns resident models + memory bar, Apphost does not, ServerCard shows Apphost, no generic fallback leaks`, async () => {
    await withDom(server, { role: 'admin', hash: '#/engine/live', handler: makeHandler(mkPayload) }, async (d) => {
      await resetCaches(d);
      d.w.location.hash = '#/engine/live';
      const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
      await d.mount(d.React.createElement(EngineSurface));
      await d.settle(200);

      const webCard = d.q('[data-machine="web"]');
      const engCard = d.q(`[data-machine="${engineId}"]`);
      const srvCard = d.q('[data-device-card="server"]');
      assert.ok(webCard, 'web card rendered');
      assert.ok(engCard, `${engineId} card rendered`);
      assert.ok(srvCard, 'server device card rendered');

      // Web card (Apphost) must NOT show MODELHOST's resident chat model or engine memory bar.
      assert.equal(webCard.querySelector('[data-model="synth-chat-big"]'), null, 'Apphost must not show resident chat models');
      assert.equal(webCard.querySelector('[role="img"][aria-label^="Memory"]'), null, 'Apphost must not show engine memory bar');
      assert.equal(webCard.querySelector('[data-slot="card-title"]').textContent, 'Apphost');

      // Engine card (MODELHOST) MUST show resident chat model, memory bar, real name, and NOT primaryTip.
      assert.ok(engCard.querySelector('[data-model="synth-chat-big"]'), 'MODELHOST must show resident chat model');
      assert.ok(engCard.querySelector('[role="img"][aria-label^="Memory on MODELHOST"]'), 'MODELHOST must show engine memory bar');
      const engTitle = engCard.querySelector('[data-slot="card-title"]');
      assert.equal(engTitle.textContent, 'MODELHOST');
      assert.notEqual(engTitle.getAttribute('title'), 'Primary — this app runs here', 'MODELHOST must not have primaryTip');

      // ServerCard must show Apphost, not "This server".
      assert.equal(srvCard.querySelector('[data-slot="card-title"]').textContent, 'Apphost');
      for (const titleEl of d.qa('[data-engine-live] [data-slot="card-title"]')) {
        assert.doesNotMatch(titleEl.textContent, /This server|This machine|Primary host/);
      }
      assert.doesNotMatch(d.q('[data-engine-live]').textContent, /This server|Primary host/);
    });
  });

  test(`Engine Connections & Machines ${label}: MODELHOST does not get primaryTip, TelemetryStrip shows MODELHOST, no generic fallback leaks`, async () => {
    await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: makeHandler(mkPayload) }, async (d) => {
      await resetCaches(d);
      d.w.location.hash = '#/engine/connections';
      const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
      await d.mount(d.React.createElement(EngineSurface));
      await d.settle(200);

      const text = d.text();
      assert.match(text, /MODELHOST · Engine up/, 'TelemetryStrip shows MODELHOST');
      assert.doesNotMatch(text, /This server|This machine|Primary host/);

      const ms02Heading = [...d.qa('span')].find((el) => el.textContent === 'MODELHOST' && el.hasAttribute('title'));
      if (ms02Heading) {
        assert.notEqual(ms02Heading.getAttribute('title'), 'Primary — this app runs here', 'MODELHOST must not have primaryTip');
      }
    });
  });

  test(`ModelPicker ${label}: default provider shows MODELHOST instead of "This server"`, async () => {
    await withDom(server, { role: 'admin', hash: '#/chat', handler: makeHandler(mkPayload) }, async (d) => {
      await resetCaches(d);
      const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
      const { WorkspaceProvider, useWorkspace } = await d.ssr('/src/v2/data/workspace.tsx');
      const Inner = () => {
        const { projects } = useWorkspace();
        return d.React.createElement(ModelPicker, { project: projects.find((x) => x.id === 'p1') ?? null });
      };
      await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Inner)));
      await d.settle(200);
      await d.click(d.q('button[aria-label^="Model "]'));
      await d.settle(200);

      assert.equal(d.q('select[aria-label="Where the model runs"]'), null, 'no nested Where the model runs select');
      const railLabels = d.qa('[data-provider-rail] [data-rail-item]').map((b) => b.getAttribute('aria-label')).filter((l) => l && l !== 'Favourites' && l !== 'Favorites');
      assert.ok(railLabels.includes('MODELHOST'), `local rail uses MODELHOST (got ${railLabels.join(', ')})`);
      assert.ok(railLabels.includes('ChatGPT / OpenAI'), `cloud provider family in rail (got ${railLabels.join(', ')})`);
      assert.doesNotMatch(railLabels.join(' '), /This server|This machine|Primary host/);
    });
  });
}

test('EngineLive (c) old server: neutral Primary host fallback works and keeps resident models on local', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: makeHandler(PAYLOAD_C) }, async (d) => {
    await resetCaches(d);
    d.w.location.hash = '#/engine/live';
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.settle(200);

    const localCard = d.q('[data-machine="local"]');
    assert.ok(localCard, 'local card rendered');
    assert.equal(localCard.querySelector('[data-slot="card-title"]').textContent, 'Primary host');
    assert.ok(localCard.querySelector('[data-model="synth-chat-big"]'), 'local card shows resident chat model');
    assert.ok(localCard.querySelector('[role="img"][aria-label^="Memory on Primary host"]'), 'local card shows memory bar');
  });
});
