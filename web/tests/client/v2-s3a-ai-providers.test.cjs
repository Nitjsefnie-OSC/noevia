'use strict';
// S3a AI Providers surface (#268): flag gating, member gating, 404 hiding,
// status headline precedence, coloured dot only on warning/error,
// detail machine name + models with kind badges, and status refresh.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const DRIVERS_PAYLOAD = {
  drivers: [
    {
      id: 'noevia-engine',
      label: 'Noevia engine',
      icon: 'cpu',
      featured: true,
      defaultBaseUrl: null,
      defaultPort: null,
      fields: [],
      keyRequired: false,
    },
    {
      id: 'openai-compatible',
      label: 'OpenAI-compatible',
      icon: 'server',
      featured: true,
      defaultBaseUrl: null,
      defaultPort: null,
      fields: [],
      keyRequired: true,
    },
  ],
};

const MACHINES_PAYLOAD = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', host: 'apphost', address: '127.0.0.1', services: ['reranker'] },
    { id: 'modelhost', builtIn: false, engineHost: true, name: 'MODELHOST', host: '10.250.0.133', address: 'http://10.250.0.133:18000', roles: ['engine'], services: ['chatFast', 'chatSmart'] },
  ],
  services: [],
  health: { machines: { web: 'up', modelhost: 'up' } },
};

const PROVIDERS_PAYLOAD = {
  providers: [
    { id: 'prov-engine', label: 'Primary Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost' },
    { id: 'prov-cloud', label: 'Cloud Gateway', baseUrl: 'https://api.example.test/v1', apiKeyMasked: 'sk-***1234', driver: 'openai-compatible', machineId: 'web' },
    { id: 'prov-disabled', label: 'Backup Endpoint', baseUrl: 'http://10.250.0.50:8000/v1', driver: 'openai-compatible', machineId: 'modelhost' },
    { id: 'prov-warn', label: 'Staging Endpoint', baseUrl: 'http://10.250.0.51:8000/v1', driver: 'openai-compatible', machineId: 'modelhost' },
    { id: 'prov-unauth', label: 'Keyed Endpoint', baseUrl: 'https://auth.example.test/v1', driver: 'openai-compatible', machineId: 'web' },
    { id: 'prov-missing', label: 'Local Studio', baseUrl: 'http://127.0.0.1:8888/v1', driver: 'openai-compatible', machineId: 'web' },
    { id: 'prov-down', label: 'Offline Endpoint', baseUrl: 'http://10.250.0.52:8000/v1', driver: 'openai-compatible', machineId: 'modelhost' },
  ],
};

function makeStatusPayload(checkedAt, version = '1.2.3') {
  return {
    providers: [
      {
        id: 'prov-engine',
        status: 'ready',
        checkedAt,
        version,
        models: [
          { id: 'chat-model-a', kind: 'chat' },
          { id: 'embed-model-b', kind: 'embedding' },
          { id: 'rerank-model-c', kind: 'reranker' },
          { id: 'dspark-chat-model-a', kind: 'drafter' },
        ],
      },
      { id: 'prov-cloud', status: 'ready', checkedAt, models: [{ id: 'chat-model-cloud', kind: 'chat' }] },
      { id: 'prov-disabled', status: 'disabled', checkedAt, models: [] },
      { id: 'prov-warn', status: 'warning', checkedAt, models: [], error: 'Slow response' },
      { id: 'prov-unauth', status: 'error', checkedAt, models: [], error: 'provider returned 401' },
      { id: 'prov-missing', status: 'error', checkedAt, models: [], error: 'Endpoint not found' },
      { id: 'prov-down', status: 'error', checkedAt, models: [], error: 'Connection timed out' },
    ],
  };
}

function baseHandler(flags, extra = {}) {
  return (rel) => {
    if (rel === '/api/features') return { flags };
    if (rel === '/api/providers') return extra.providers ?? PROVIDERS_PAYLOAD;
    if (rel === '/api/providers/drivers') return extra.drivers ? extra.drivers() : DRIVERS_PAYLOAD;
    if (rel === '/api/providers/status') return extra.status ? extra.status() : makeStatusPayload(Date.now() - 120_000);
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };
}

test('flag gating: aiPane off or aiProviders off hides #/ai and sends no requests to /drivers or /status', async () => {
  for (const flags of [{ aiPane: false, aiProviders: true }, { aiPane: true, aiProviders: false }]) {
    await withDom(server, { role: 'admin', hash: '#/ai', handler: baseHandler(flags) }, async ({ React, ssr, mount, settle, requests, q, text }) => {
      (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { AiAvailabilityProvider, useAiAvailable } = await ssr('/src/v2/data/ai-availability.tsx');
      const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

      function Probe() {
        const avail = useAiAvailable();
        return React.createElement('div', null,
          React.createElement('span', { 'data-avail': String(avail) }),
          React.createElement(AiSurface),
        );
      }

      await mount(React.createElement(AiAvailabilityProvider, null, React.createElement(Probe)));
      await settle();

      assert.equal(q('[data-avail]').getAttribute('data-avail'), 'false');
      assert.equal(q('[data-provider-detail]'), null);
      assert.equal(text(), '');
      const probed = requests.filter((r) => r.url === '/api/providers/drivers' || r.url === '/api/providers/status');
      assert.equal(probed.length, 0, `expected no /drivers or /status calls for flags ${JSON.stringify(flags)}`);
    });
  }
});

// S3c: a member gets the pane read-only (plan §2.4); the read-only detail is covered in v2-ai-pane-s3c.test.cjs.
test('member role: #/ai is offered read-only and shows no add or discover controls', async () => {
  await withDom(server, { role: 'member', hash: '#/ai', handler: baseHandler({ aiPane: true, aiProviders: true }) }, async ({ React, ssr, mount, waitFor, requests, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable } = await ssr('/src/v2/data/ai-availability.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    function Probe() {
      const avail = useAiAvailable();
      return React.createElement('div', null,
        React.createElement('span', { 'data-avail': String(avail) }),
        React.createElement(AiSurface),
      );
    }

    await mount(React.createElement(AiAvailabilityProvider, null, React.createElement(Probe)));
    await waitFor(() => q('[data-avail="true"]') && q('[data-provider-title]'), { what: 'member read-only pane' });

    assert.ok(q('[data-provider-detail]'));
    assert.equal(q('[data-add-provider-btn]'), null);
    assert.equal(q('[data-discover-btn]'), null);
    assert.equal(requests.filter((r) => r.method !== 'GET').length, 0);
  });
});

test('404 from /api/providers/status hides the AI surface', async () => {
  const { json } = require('./v2-dom-harness.cjs');
  const handler = baseHandler({ aiPane: true, aiProviders: true }, {
    status: () => json({ error: 'not found' }, 404),
  });

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, settle, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable } = await ssr('/src/v2/data/ai-availability.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    function Probe() {
      const avail = useAiAvailable();
      return React.createElement('div', null,
        React.createElement('span', { 'data-avail': String(avail) }),
        React.createElement(AiSurface),
      );
    }

    await mount(React.createElement(AiAvailabilityProvider, null, React.createElement(Probe)));
    await settle();

    assert.equal(q('[data-avail]').getAttribute('data-avail'), 'false');
    assert.equal(q('[data-provider-detail]'), null);
  });
});

test('status precedence, coloured dots only on warning/error, detail machine/models, and refresh', async () => {
  let statusCalls = 0;
  const handler = baseHandler({ aiPane: true, aiProviders: true }, {
    status: () => {
      statusCalls += 1;
      return makeStatusPayload(Date.now() - (statusCalls === 1 ? 120_000 : 5_000), statusCalls === 1 ? '1.2.3' : '1.2.4');
    },
  });

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q, qa }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(
      React.createElement(TooltipProvider, null,
        React.createElement(AiSurface),
      ),
    );

    await waitFor(() => q('[data-provider-row="prov-engine"]'), { what: 'provider rows' });

    // List rows: driver label + version + status precedence headlines
    const engineRow = q('[data-provider-row="prov-engine"]');
    assert.match(engineRow.textContent, /Primary Engine/);
    assert.match(engineRow.textContent, /Noevia engine/);
    assert.match(engineRow.textContent, /v1\.2\.3/);
    assert.match(engineRow.textContent, /Available/);
    assert.equal(engineRow.querySelector('[data-status-dot]'), null, 'ready/available row has no coloured dot');

    // S3c device tabs: MODELHOST's providers first; the web host's (Apphost) under their own tab.
    const ms02Rows = { warnRow: q('[data-provider-row="prov-warn"]'), disabledRow: q('[data-provider-row="prov-disabled"]'), downRow: q('[data-provider-row="prov-down"]') };
    assert.equal(q('[data-provider-row="prov-cloud"]'), null, 'cloud rows sit under the Apphost tab');

    // Detail pane for selected engine provider: machine name, address, chat models; helper models folded with S1 helper-kind badges
    assert.equal(q('[data-provider-machine]').textContent, 'MODELHOST');
    assert.equal(q('[data-provider-address]').textContent, 'http://10.250.0.133:18000/v1');
    assert.deepEqual(qa('[data-models-group="chat"] li').map((el) => el.textContent), ['chat-model-aChat']);
    await click(q('[data-models-helpers-toggle]'));
    const modelItems = qa('[data-models-group="helpers"] li').map((el) => el.textContent);
    assert.equal(modelItems.length, 3);
    assert.match(modelItems[0], /embed-model-b.*Search index/);
    assert.match(modelItems[1], /rerank-model-c.*Reranker/);
    assert.match(modelItems[2], /dspark-chat-model-a.*Speeds up chat-model-a/);

    await click(q('[data-device-tab="Apphost"]'));
    await waitFor(() => q('[data-provider-row="prov-cloud"]'), { what: 'Apphost tab rows' });
    const cloudRow = q('[data-provider-row="prov-cloud"]');
    assert.match(cloudRow.textContent, /Authenticated/);
    assert.equal(cloudRow.querySelector('[data-status-dot]'), null, 'authenticated row has no coloured dot');

    const { disabledRow, warnRow, downRow } = ms02Rows;
    assert.match(disabledRow.textContent, /Off/);
    assert.equal(disabledRow.querySelector('[data-status-dot]'), null, 'disabled row has no coloured dot');

    assert.match(warnRow.textContent, /Needs attention/);
    assert.equal(warnRow.querySelector('[data-status-dot]')?.getAttribute('data-status-dot'), 'warning');

    const unauthRow = q('[data-provider-row="prov-unauth"]');
    assert.match(unauthRow.textContent, /Not authenticated/);
    assert.equal(unauthRow.querySelector('[data-status-dot]')?.getAttribute('data-status-dot'), 'error');

    const missingRow = q('[data-provider-row="prov-missing"]');
    assert.match(missingRow.textContent, /Not found/);
    assert.equal(missingRow.querySelector('[data-status-dot]')?.getAttribute('data-status-dot'), 'error');

    assert.match(downRow.textContent, /Unavailable/);
    assert.equal(downRow.querySelector('[data-status-dot]')?.getAttribute('data-status-dot'), 'error');

    // Selecting cloud row shows web host name (Apphost)
    await click(cloudRow);
    assert.equal(q('[data-provider-machine]').textContent, 'Apphost');

    // Checked relative time and Refresh button refetches /api/providers/status
    assert.match(q('[data-providers-checked]').textContent, /Checked 2 minutes ago/);
    const callsBefore = statusCalls;
    await click(q('button[aria-label="Refresh provider status"]'));
    await waitFor(() => statusCalls > callsBefore && /Checked just now/.test(q('[data-providers-checked]').textContent), { what: 'status refresh' });
    await click(q('[data-device-tab="MODELHOST"]'));
    await click(q('[data-provider-row="prov-engine"]'));
    assert.match(q('[data-provider-detail]').textContent, /v1\.2\.4/);
  });
});

test('getProviderStatusSummary covers Checking precedence when status is pending', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: baseHandler({ aiPane: true, aiProviders: true }) }, async ({ ssr }) => {
    const { getProviderStatusSummary } = await ssr('/src/v2/lib/provider-status.ts');
    const summary = getProviderStatusSummary({ id: 'p1', label: 'P1', baseUrl: 'http://localhost' }, undefined, true);
    assert.equal(summary.kind, 'checking');
    assert.equal(summary.dot, null);
    assert.equal(summary.headlineKey, 'ai.providers.status.checking');
  });
});
