'use strict';
// S3b AI Providers management (#272): reason codes + regex fallback + Off,
// enable/disable toggle (PUT + re-read, hidden on default & member, inline error),
// add provider wizard (featured/show-more, driver.fields, defaultBaseUrl/defaultPort prefill, POST + re-read + select),
// discover (results prefill wizard, empty state, 403/404 hides button).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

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
      fields: [{ key: 'machineId', label: 'Machine', kind: 'text', required: false }],
      keyRequired: false,
    },
    {
      id: 'cloud-preset',
      label: 'Cloud Preset',
      icon: 'cloud',
      featured: true,
      defaultBaseUrl: 'https://cloud.example.test/v1',
      defaultPort: null,
      fields: [
        { key: 'apiKey', label: 'API key', kind: 'secret', required: true },
        { key: 'contextTokens', label: 'Context limit', kind: 'int', required: false },
      ],
      keyRequired: true,
    },
    {
      id: 'local-runner',
      label: 'Local Runner',
      icon: 'server',
      featured: false,
      defaultBaseUrl: null,
      defaultPort: 11434,
      fields: [{ key: 'machineId', label: 'Machine', kind: 'text', required: false }],
      keyRequired: false,
    },
  ],
};

const MACHINES_PAYLOAD = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', host: 'apphost', address: '127.0.0.1', services: [] },
    { id: 'modelhost', builtIn: false, engineHost: true, name: 'MODELHOST', host: '10.250.0.133', address: 'http://10.250.0.133:18000', roles: ['engine'], services: [] },
  ],
  services: [],
  health: { machines: { web: 'up', modelhost: 'up' } },
};

function makeReasonProviders() {
  return {
    providers: [
      { id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
      { id: 'p-not-found', label: 'Missing Row', baseUrl: 'http://127.0.0.1:8000/v1', driver: 'local-runner', machineId: 'web', enabled: true },
      { id: 'p-unauth', label: 'Unauth Row', baseUrl: 'https://cloud.example.test/v1', driver: 'cloud-preset', machineId: 'web', enabled: true },
      { id: 'p-unavail', label: 'Down Row', baseUrl: 'http://127.0.0.1:9000/v1', driver: 'local-runner', machineId: 'web', enabled: true },
      { id: 'p-not-approved', label: 'Unapproved Row', baseUrl: 'https://unapproved.example.test/v1', driver: 'cloud-preset', machineId: 'web', enabled: true },
      { id: 'p-invalid-url', label: 'Bad URL Row', baseUrl: 'not-a-url', driver: 'cloud-preset', machineId: 'web', enabled: true },
      { id: 'p-disabled', label: 'Turned Off Row', baseUrl: 'http://127.0.0.1:9001/v1', driver: 'local-runner', machineId: 'web', enabled: false },
      { id: 'p-legacy-nf', label: 'Legacy 404 Row', baseUrl: 'http://127.0.0.1:9002/v1', driver: 'local-runner', machineId: 'web', enabled: true },
      { id: 'p-legacy-auth', label: 'Legacy 401 Row', baseUrl: 'https://legacy.example.test/v1', driver: 'cloud-preset', machineId: 'web', enabled: true },
    ],
  };
}

function makeReasonStatus() {
  const now = Date.now();
  return {
    providers: [
      { id: 'p-default', status: 'ready', checkedAt: now, models: [{ id: 'm1', kind: 'chat' }] },
      { id: 'p-not-found', status: 'error', reason: 'not_found', checkedAt: now, models: [], error: 'HTTP 404' },
      // error mentions 404, but reason is unauthenticated -> reason wins over regex
      { id: 'p-unauth', status: 'error', reason: 'unauthenticated', checkedAt: now, models: [], error: '404 key endpoint rejected' },
      // error mentions 401, but reason is unavailable -> reason wins over regex
      { id: 'p-unavail', status: 'error', reason: 'unavailable', checkedAt: now, models: [], error: '401 upstream proxy reset' },
      { id: 'p-not-approved', status: 'warning', reason: 'not_approved', checkedAt: now, models: [], error: 'Origin not on allowlist' },
      { id: 'p-invalid-url', status: 'error', reason: 'invalid_url', checkedAt: now, models: [], error: 'Malformed baseUrl' },
      { id: 'p-disabled', status: 'disabled', reason: 'disabled', checkedAt: now, models: [] },
      // No reason field: older server regex fallback
      { id: 'p-legacy-nf', status: 'error', checkedAt: now, models: [], error: 'Endpoint not found' },
      { id: 'p-legacy-auth', status: 'error', checkedAt: now, models: [], error: 'provider returned 401' },
    ],
  };
}

test('reason codes map to distinct labels and dots, disabled shows Off with no dot, and regex runs only when reason is absent', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return makeReasonProviders();
    if (rel === '/api/providers/drivers') return DRIVERS_PAYLOAD;
    if (rel === '/api/providers/status') return makeReasonStatus();
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    // S3c device tabs: these rows run on the web host, under its tab.
    await waitFor(() => q('[data-device-tab="Apphost"]'), { what: 'device tabs' });
    await click(q('[data-device-tab="Apphost"]'));
    await waitFor(() => q('[data-provider-row="p-not-found"]'), { what: 'reason rows' });

    const cases = [
      ['p-not-found', /Not found/, 'error', 'HTTP 404'],
      ['p-unauth', /Not authenticated/, 'error', '404 key endpoint rejected'],
      ['p-unavail', /Unavailable/, 'error', '401 upstream proxy reset'],
      ['p-not-approved', /Not approved/, 'warning', 'Origin not on allowlist'],
      ['p-invalid-url', /Invalid URL/, 'error', 'Malformed baseUrl'],
      ['p-disabled', /Off/, null, null],
      ['p-legacy-nf', /Not found/, 'error', 'Endpoint not found'],
      ['p-legacy-auth', /Not authenticated/, 'error', 'provider returned 401'],
    ];

    for (const [id, labelRe, dot, detailText] of cases) {
      const row = q(`[data-provider-row="${id}"]`);
      assert.match(row.textContent, labelRe, `${id} headline`);
      const dotEl = row.querySelector('[data-status-dot]');
      if (dot === null) {
        assert.equal(dotEl, null, `${id} has no dot`);
      } else {
        assert.equal(dotEl?.getAttribute('data-status-dot'), dot, `${id} dot`);
      }
      if (detailText) {
        await click(row);
        assert.match(q('[data-provider-detail]').textContent, new RegExp(detailText.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));
      }
    }
  });
});

test('enable/disable switch sends PUT {enabled}, re-reads list + status, is hidden on default row and for members, and shows write errors inline', async () => {
  let providersList = [
    { id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
    { id: 'p-custom', label: 'Custom Endpoint', baseUrl: 'http://127.0.0.1:8000/v1', driver: 'local-runner', machineId: 'web', enabled: true },
  ];
  let statusList = [
    { id: 'p-default', status: 'ready', checkedAt: Date.now(), models: [] },
    { id: 'p-custom', status: 'ready', checkedAt: Date.now(), models: [] },
  ];
  let failPut = false;
  const putBodies = [];
  let listReads = 0;
  let statusReads = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'GET') {
      listReads += 1;
      return { providers: providersList };
    }
    if (rel === '/api/providers/p-custom' && method === 'PUT') {
      const putBody = body ?? {};
      putBodies.push(putBody);
      if (failPut) return json({ error: 'Default provider cannot be disabled.' }, 400);
      providersList = providersList.map((p) => (p.id === 'p-custom' ? { ...p, enabled: putBody.enabled } : p));
      statusList = statusList.map((s) => (s.id === 'p-custom' ? { ...s, status: putBody.enabled ? 'ready' : 'disabled', reason: putBody.enabled ? undefined : 'disabled' } : s));
      return providersList.find((p) => p.id === 'p-custom');
    }
    if (rel === '/api/providers/drivers') return DRIVERS_PAYLOAD;
    if (rel === '/api/providers/status') {
      statusReads += 1;
      return { providers: statusList };
    }
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-provider-row="p-default"]'), { what: 'default row' });

    // Default row gets no switch
    assert.equal(q('[data-provider-toggle="p-default"]'), null, 'env default row has no switch');

    // Custom row gets a switch (S3c: it sits under its machine's device tab)
    if (!q('[data-provider-row="p-custom"]')) await click(q('[data-device-tab="Apphost"]'));
    await click(q('[data-provider-row="p-custom"]'));
    const toggle = await waitFor(() => q('[data-provider-toggle="p-custom"]'), { what: 'custom toggle' });
    assert.equal(toggle.getAttribute('aria-checked'), 'true');

    const beforeList = listReads;
    const beforeStatus = statusReads;
    await click(toggle);
    await waitFor(() => q('[data-provider-toggle="p-custom"]')?.getAttribute('aria-checked') === 'false', { what: 'toggle off' });

    assert.deepEqual(putBodies, [{ enabled: false }]);
    assert.ok(listReads > beforeList, 're-reads provider list after PUT');
    assert.ok(statusReads > beforeStatus, 're-reads provider status after PUT');
    assert.match(q('[data-provider-row="p-custom"]').textContent, /Off/);

    // Inline write error
    failPut = true;
    await click(q('[data-provider-toggle="p-custom"]'));
    const errEl = await waitFor(() => q('[data-provider-toggle-error]'), { what: 'inline toggle error' });
    assert.match(errEl.textContent, /Default provider cannot be disabled/);
  });

  // Member sees no switch (getProviderStatusSummary/AiSurface)
  await withDom(server, { role: 'member', hash: '#/ai', handler }, async ({ React, ssr, mount, settle, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');
    await mount(React.createElement(AiSurface));
    await settle();
    assert.equal(q('[data-provider-toggle]'), null, 'members see no switch');
  });
});

test('add provider wizard: featured vs show-more, driver.fields + defaultPort prefill, POST body + re-read + select new row', async () => {
  let providersList = [
    { id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
  ];
  const postBodies = [];
  let listReads = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'GET') {
      listReads += 1;
      return { providers: providersList };
    }
    if (rel === '/api/providers' && method === 'POST') {
      const postBody = body ?? {};
      postBodies.push(postBody);
      const created = { id: 'p-new-1', label: postBody.label, baseUrl: postBody.baseUrl, driver: postBody.driver, machineId: null, enabled: true };
      providersList = [...providersList, { ...created, machineId: postBody.machineId ?? 'modelhost' }];
      // POST echo returns unreliable machineId: null per contract; GET /api/providers has the real one
      return created;
    }
    if (rel === '/api/providers/drivers') return DRIVERS_PAYLOAD;
    if (rel === '/api/providers/status') return { providers: [{ id: 'p-default', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, setValue, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-add-provider-btn]'), { what: 'add provider button' });

    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'), { what: 'featured drivers' });

    // Non-featured driver hidden until Show more
    assert.equal(q('[data-driver-option="local-runner"]'), null);
    await click(q('[data-wizard-show-more]'));
    await waitFor(() => q('[data-driver-option="local-runner"]'), { what: 'show-more driver' });

    // Pick cloud-preset: prefills defaultBaseUrl and renders secret + int fields from driver.fields
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-form]'), { what: 'wizard form' });
    assert.equal(q('[data-wizard-field="baseUrl"]').value, 'https://cloud.example.test/v1');
    assert.equal(q('[data-wizard-field="contextTokens"]').getAttribute('type'), 'number');
    assert.ok(q('[data-wizard-field="apiKey"]'));

    // Go back, pick local-runner, and check submit
    await click(q('[data-wizard-back]'));
    await waitFor(() => q('[data-driver-option="local-runner"]'), { what: 'back to driver picker' });
    await click(q('[data-driver-option="local-runner"]'));
    await waitFor(() => q('[data-wizard-form]'), { what: 'local-runner form' });

    await setValue(q('[data-wizard-field="label"]'), 'Studio Box');
    await setValue(q('[data-wizard-field="baseUrl"]'), 'http://10.250.0.133:11434/v1');

    const beforeReads = listReads;
    await click(q('[data-wizard-submit]'));
    await waitFor(() => q('[data-provider-row="p-new-1"]'), { what: 'new provider row' });

    assert.equal(postBodies.length, 1);
    assert.equal(postBodies[0].label, 'Studio Box');
    assert.equal(postBodies[0].baseUrl, 'http://10.250.0.133:11434/v1');
    assert.equal(postBodies[0].driver, 'local-runner');
    assert.equal(postBodies[0].enabled, true);
    assert.ok(listReads > beforeReads, 're-reads GET /api/providers after POST');
    assert.equal(q('[data-provider-row="p-new-1"]').getAttribute('aria-pressed'), 'true', 'new row is selected');
    assert.equal(q('[data-provider-machine]').textContent, 'MODELHOST', 'uses re-read machineId rather than POST echo');
  });
});

test('discover: results prefill wizard, empty state on [], and button hidden on 403/404', async () => {
  let discoverMode = 'results';
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: [{ id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true }] };
    if (rel === '/api/providers/drivers') return DRIVERS_PAYLOAD;
    if (rel === '/api/providers/status') return { providers: [{ id: 'p-default', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    if (rel === '/api/providers/discover' && method === 'POST') {
      if (discoverMode === 'empty') return [];
      if (discoverMode === '403') return json({ error: 'administrator required' }, 403);
      if (discoverMode === '404') return json({ error: 'not found' }, 404);
      return [
        {
          machineId: 'modelhost',
          address: 'http://10.250.0.133',
          port: 11434,
          driverGuess: 'local-runner',
          models: [{ id: 'm-a', kind: 'chat' }, { id: 'm-b', kind: 'chat' }],
        },
      ];
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-discover-btn]'), { what: 'discover button' });

    // Results -> prefill wizard
    await click(q('[data-discover-btn]'));
    const item = await waitFor(() => q('[data-discover-item="0"]'), { what: 'discover result' });
    assert.match(item.textContent, /MODELHOST/);
    assert.match(item.textContent, /http:\/\/10\.250\.0\.133:11434/);
    assert.match(item.textContent, /Local Runner/);
    assert.match(item.textContent, /2 models/);

    await click(q('[data-discover-add="0"]'));
    await waitFor(() => q('[data-wizard-form]'), { what: 'prefilled wizard' });
    assert.equal(q('[data-wizard-field="baseUrl"]').value, 'http://10.250.0.133:11434/v1');
    await click(q('[data-wizard-form] button[type="button"]:not([data-wizard-back])'));

    // Empty state
    discoverMode = 'empty';
    await click(q('[data-discover-btn]'));
    const emptyEl = await waitFor(() => q('[data-discover-empty]'), { what: 'discover empty state' });
    assert.match(emptyEl.textContent, /No providers found/);

    // 403 hides button
    discoverMode = '403';
    await click(q('[data-discover-btn]'));
    await waitFor(() => q('[data-discover-btn]') === null, { what: 'discover hidden on 403' });
  });

  // 404 hides button
  discoverMode = '404';
  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-discover-btn]'), { what: 'discover button for 404' });
    await click(q('[data-discover-btn]'));
    await waitFor(() => q('[data-discover-btn]') === null, { what: 'discover hidden on 404' });
  });
});
