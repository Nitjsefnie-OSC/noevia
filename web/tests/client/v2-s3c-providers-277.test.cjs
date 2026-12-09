'use strict';
// S3c AI Providers follow-ups (#277):
// R1: clear form values (including apiKey) on dialog close, after createProvider resolves, and on Back
// R2: don't double the port in discovery list when item.address already includes a port
// R3: hide enable/disable Switch on chatgpt-oauth / external rows
// R4: no duplicate POST when onCreated throws, chatgpt driver (fields: []) handling, shared flag, and drivers refresh doesn't wipe edits.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const DRIVERS_WITH_CHATGPT = {
  drivers: [
    {
      id: 'chatgpt',
      label: 'ChatGPT',
      icon: 'chatgpt',
      featured: true,
      defaultBaseUrl: null,
      defaultPort: null,
      fields: [],
      keyRequired: false,
    },
    {
      id: 'cloud-preset',
      label: 'Cloud Preset',
      icon: 'cloud',
      featured: true,
      defaultBaseUrl: 'https://cloud.example.test/v1',
      defaultPort: null,
      fields: [{ key: 'apiKey', label: 'API key', kind: 'secret', required: true }],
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

test('R1: AddProviderDialog clears apiKey and form values on Back, on close, and immediately after createProvider resolves', async () => {
  let failReloadOnce = false;
  let providersList = [
    { id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
  ];
  let getProvidersCount = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'GET') {
      getProvidersCount += 1;
      if (failReloadOnce && getProvidersCount > 1) {
        failReloadOnce = false;
        return json({ error: 'transient reload failure' }, 500);
      }
      return { providers: providersList };
    }
    if (rel === '/api/providers' && method === 'POST') {
      const created = { id: 'p-r1', label: body.label, baseUrl: body.baseUrl, driver: body.driver, machineId: 'web', enabled: true };
      providersList = [...providersList, created];
      return created;
    }
    if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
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

    // 1. Back clears apiKey
    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-field="apiKey"]'));
    await setValue(q('[data-wizard-field="label"]'), 'Temp Name');
    await setValue(q('[data-wizard-field="apiKey"]'), 'sk-secret-back');
    assert.equal(q('[data-wizard-field="apiKey"]').value, 'sk-secret-back');

    await click(q('[data-wizard-back]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-field="apiKey"]'));
    assert.equal(q('[data-wizard-field="apiKey"]').value, '', 'apiKey cleared on Back');
    assert.equal(q('[data-wizard-field="label"]').value, '', 'label cleared on Back');

    // 2. Close (Cancel) clears apiKey even while AddProviderDialog stays mounted
    await setValue(q('[data-wizard-field="apiKey"]'), 'sk-secret-cancel');
    const cancelBtn = Array.from(document.querySelectorAll('button')).find((b) => b.textContent.trim() === 'Cancel');
    await click(cancelBtn);
    await waitFor(() => !q('[data-add-provider-dialog]'));

    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-field="apiKey"]'));
    assert.equal(q('[data-wizard-field="apiKey"]').value, '', 'apiKey cleared on close');

    // 3. After createProvider resolves, apiKey is cleared immediately (even if reload throws and dialog stays open)
    failReloadOnce = true;
    await setValue(q('[data-wizard-field="label"]'), 'Cloud Key');
    await setValue(q('[data-wizard-field="apiKey"]'), 'sk-secret-submit');
    await click(q('[data-wizard-submit]'));
    await waitFor(() => q('[data-wizard-error]'), { what: 'reload error after create' });
    assert.equal(q('[data-wizard-field="apiKey"]').value, '', 'apiKey cleared immediately after createProvider resolves');
  });
});

test('R2: discover list formats cleanAddr without doubling port when address already has a port', async () => {
  const handler = (rel, method) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: [{ id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true }] };
    if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
    if (rel === '/api/providers/status') return { providers: [{ id: 'p-default', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    if (rel === '/api/providers/discover' && method === 'POST') {
      return [
        { machineId: 'modelhost', address: 'http://10.250.0.133:18000', port: 11434, driverGuess: 'local-runner', models: [{ id: 'm1', kind: 'chat' }] },
      ];
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-discover-btn]'));
    await click(q('[data-discover-btn]'));
    const item = await waitFor(() => q('[data-discover-item="0"]'));
    const shownAddr = item.querySelector('code').textContent;
    assert.equal(shownAddr, 'http://10.250.0.133:11434', 'address label replaces existing port instead of doubling it');

    await click(q('[data-discover-add="0"]'));
    await waitFor(() => q('[data-wizard-field="baseUrl"]'));
    assert.equal(q('[data-wizard-field="baseUrl"]').value, `${shownAddr}/v1`, 'list label and Add prefill agree');
  });
});

test('R3: no enable/disable Switch on chatgpt-oauth or external provider rows', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') {
      return {
        providers: [
          { id: 'p-chatgpt', label: 'ChatGPT', baseUrl: 'https://chatgpt.com/backend-api/codex', kind: 'chatgpt-oauth', external: true, driver: 'chatgpt', machineId: 'web', enabled: true },
          { id: 'p-ext', label: 'External Row', baseUrl: 'https://ext.example.test/v1', external: true, driver: 'openai', machineId: 'web', enabled: true },
          { id: 'p-custom', label: 'Custom Row', baseUrl: 'http://127.0.0.1:11434/v1', driver: 'local-runner', machineId: 'web', enabled: true },
        ],
      };
    }
    if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
    if (rel === '/api/providers/status') {
      return {
        providers: [
          { id: 'p-chatgpt', status: 'ready', checkedAt: Date.now(), models: [] },
          { id: 'p-ext', status: 'ready', checkedAt: Date.now(), models: [] },
          { id: 'p-custom', status: 'ready', checkedAt: Date.now(), models: [] },
        ],
      };
    }
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-provider-row="p-chatgpt"]'));
    assert.equal(q('[data-provider-toggle="p-chatgpt"]'), null, 'chatgpt-oauth row has no Switch');

    await click(q('[data-provider-row="p-ext"]'));
    await waitFor(() => q('[data-provider-address]')?.textContent === 'https://ext.example.test/v1');
    assert.equal(q('[data-provider-toggle="p-ext"]'), null, 'external row has no Switch');

    await click(q('[data-provider-row="p-custom"]'));
    await waitFor(() => q('[data-provider-toggle="p-custom"]'), { what: 'normal custom row still has Switch' });
  });
});

test('R4a + R4c: no duplicate POST when onCreated throws, and shared flag is sent in POST', async () => {
  const postBodies = [];
  let failReloadOnce = true;
  let providersList = [
    { id: 'p-default', label: 'Default Engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
  ];
  let getProvidersCount = 0;

  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'GET') {
      getProvidersCount += 1;
      if (getProvidersCount > 1 && failReloadOnce) {
        failReloadOnce = false;
        return json({ error: 'reload failed' }, 500);
      }
      return { providers: providersList };
    }
    if (rel === '/api/providers' && method === 'POST') {
      postBodies.push(body);
      const created = { id: 'p-shared-1', label: body.label, baseUrl: body.baseUrl, driver: body.driver, shared: body.shared, machineId: 'web', enabled: true };
      providersList = [...providersList, created];
      return created;
    }
    if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
    if (rel === '/api/providers/status') return { providers: [{ id: 'p-default', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, setValue, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-add-provider-btn]'));
    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-field="shared"]'));

    await setValue(q('[data-wizard-field="label"]'), 'Shared Cloud');
    await setValue(q('[data-wizard-field="apiKey"]'), 'sk-shared');
    await click(q('[data-wizard-field="shared"]'));

    // First submit: POST succeeds, reload throws -> dialog stays open with error
    await click(q('[data-wizard-submit]'));
    await waitFor(() => q('[data-wizard-error]'));
    assert.equal(postBodies.length, 1);
    assert.equal(postBodies[0].shared, true, 'shared flag respected in POST body');

    // Retry submit: completes reload without a second POST
    await click(q('[data-wizard-submit]'));
    await waitFor(() => q('[data-provider-row="p-shared-1"]'), { what: 'dialog closes and selects created row' });
    assert.equal(postBodies.length, 1, 'never POSTs twice when onCreated throws');
  });
});

test('R4b: featured chatgpt driver is excluded when chatgptOAuth is off and routes to ChatGPT sign-in flow when on', async () => {
  // Off: excluded from picker
  await withDom(server, {
    role: 'admin',
    hash: '#/ai',
    handler: (rel) => {
      if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, chatgptOAuth: false } };
      if (rel === '/api/providers') return { providers: [] };
      if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
      if (rel === '/api/providers/status') return { providers: [] };
      if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
      return undefined;
    },
  }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-add-provider-btn]'));
    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    assert.equal(q('[data-driver-option="chatgpt"]'), null, 'chatgpt driver excluded when chatgptOAuth is off');
  });

  // On: routes to ChatGPT sign-in flow, not generic form
  await withDom(server, {
    role: 'admin',
    hash: '#/ai',
    handler: (rel) => {
      if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, chatgptOAuth: true } };
      if (rel === '/api/providers') return { providers: [] };
      if (rel === '/api/providers/drivers') return DRIVERS_WITH_CHATGPT;
      if (rel === '/api/providers/status') return { providers: [] };
      if (rel === '/api/providers/chatgpt') return { state: 'disconnected' };
      if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
      return undefined;
    },
  }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-add-provider-btn]'));
    await click(q('[data-add-provider-btn]'));
    await waitFor(() => q('[data-driver-option="chatgpt"]'));
    await click(q('[data-driver-option="chatgpt"]'));
    await waitFor(() => q('[data-wizard-chatgpt]'), { what: 'ChatGPT sign-in flow rendered' });
    assert.equal(q('[data-wizard-form]'), null, 'generic Name/Address form is not rendered for chatgpt');
  });
});

test('R4d: refreshing drivers list while AddProviderDialog is open does not wipe user edits', async () => {
  await withDom(server, {
    role: 'admin',
    hash: '#/ai',
    handler: (rel) => {
      if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
      return undefined;
    },
  }, async ({ React, ssr, mount, waitFor, click, setValue, q }) => {
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AddProviderDialog } = await ssr('/src/v2/surfaces/AddProviderDialog.tsx');

    function Harness({ drivers }) {
      return React.createElement(
        TooltipProvider,
        null,
        React.createElement(AddProviderDialog, {
          open: true,
          onOpenChange: () => {},
          drivers,
          machines: MACHINES_PAYLOAD,
          prefill: null,
          onCreated: () => {},
          renderDriverIcon: () => null,
        }),
      );
    }

    await mount(React.createElement(Harness, { drivers: DRIVERS_WITH_CHATGPT.drivers }));
    await waitFor(() => q('[data-driver-option="cloud-preset"]'));
    await click(q('[data-driver-option="cloud-preset"]'));
    await waitFor(() => q('[data-wizard-field="label"]'));
    await setValue(q('[data-wizard-field="label"]'), 'My Custom Label');
    await setValue(q('[data-wizard-field="apiKey"]'), 'sk-in-progress');

    // Re-render with a fresh drivers array reference
    const refreshedDrivers = DRIVERS_WITH_CHATGPT.drivers.map((d) => ({ ...d }));
    await mount(React.createElement(Harness, { drivers: refreshedDrivers }));
    await waitFor(() => q('[data-wizard-field="label"]'));

    assert.equal(q('[data-wizard-field="label"]').value, 'My Custom Label', 'label preserved across drivers refresh');
    assert.equal(q('[data-wizard-field="apiKey"]').value, 'sk-in-progress', 'apiKey preserved across drivers refresh');
  });
});

test('#281 residual 1: ChatGptCard onChanged handles onCreated rejection inline without unhandledRejection', async () => {
  const unhandled = [];
  const onUnhandled = (reason) => unhandled.push(reason);
  process.on('unhandledRejection', onUnhandled);
  try {
    const handler = (rel, method) => {
      if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, chatgptOAuth: true } };
      if (rel === '/api/providers/chatgpt' && method === 'GET') return { state: 'connected', account: { email: 'qa@example.test', plan: 'plus' } };
      if (rel === '/api/providers/chatgpt' && method === 'DELETE') return { ok: true };
      if (rel === '/api/providers/chatgpt/models') return { models: ['gpt-5'] };
      return undefined;
    };

    await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q, settle }) => {
      (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
      const { AddProviderDialog } = await ssr('/src/v2/surfaces/AddProviderDialog.tsx');

      await mount(React.createElement(
        TooltipProvider,
        null,
        React.createElement(AddProviderDialog, {
          open: true,
          onOpenChange: () => {},
          drivers: DRIVERS_WITH_CHATGPT.drivers,
          machines: MACHINES_PAYLOAD,
          prefill: null,
          onCreated: async () => { throw new Error('reload boom'); },
          renderDriverIcon: () => null,
        }),
      ));

      await waitFor(() => q('[data-driver-option="chatgpt"]'));
      await click(q('[data-driver-option="chatgpt"]'));
      await waitFor(() => q('[data-wizard-chatgpt]'));
      await waitFor(() => Array.from(document.querySelectorAll('button')).find((b) => b.textContent.trim() === 'Disconnect'));
      await click(Array.from(document.querySelectorAll('button')).find((b) => b.textContent.trim() === 'Disconnect'));
      await waitFor(() => q('[role="alertdialog"]'));
      const confirmBtn = Array.from(document.querySelectorAll('[role="alertdialog"] button')).find((b) => b.textContent.trim() === 'Disconnect');
      await click(confirmBtn);
      await waitFor(() => q('[data-wizard-error]'), { what: 'inline error from onCreated rejection' });
      await settle(100);

      assert.equal(unhandled.length, 0, 'no unhandled promise rejection');
      assert.equal(q('[data-wizard-error]').textContent, 'Could not add provider.');
    });
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }
});

test('#281 residual 2: machine Select is disabled while submitting or pendingCreated', async () => {
  let resolvePost;
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers' && method === 'POST') {
      return new Promise((resolve) => {
        resolvePost = () => resolve(json({ id: 'p-mach-1', label: body.label, baseUrl: body.baseUrl, driver: body.driver, machineId: body.machineId ?? 'modelhost', enabled: true }));
      });
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, setValue, q, settle }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AddProviderDialog } = await ssr('/src/v2/surfaces/AddProviderDialog.tsx');

    await mount(React.createElement(
      TooltipProvider,
      null,
      React.createElement(AddProviderDialog, {
        open: true,
        onOpenChange: () => {},
        drivers: DRIVERS_WITH_CHATGPT.drivers,
        machines: MACHINES_PAYLOAD,
        prefill: null,
        onCreated: async () => { throw new Error('reload failed'); },
        renderDriverIcon: () => null,
      }),
    ));

    await waitFor(() => q('[data-wizard-show-more]'));
    await click(q('[data-wizard-show-more]'));
    await waitFor(() => q('[data-driver-option="local-runner"]'));
    await click(q('[data-driver-option="local-runner"]'));
    await waitFor(() => q('[data-wizard-field="machineId"]'));

    await setValue(q('[data-wizard-field="label"]'), 'My Runner');
    await setValue(q('[data-wizard-field="baseUrl"]'), 'http://10.250.0.133:11434/v1');

    const machineTrigger = () => q('[data-wizard-field="machineId"]');
    assert.equal(machineTrigger().disabled, false, 'machine Select enabled before submit');

    // Submit while POST is in flight (submitting === true)
    await click(q('[data-wizard-submit]'));
    await waitFor(() => typeof resolvePost === 'function', { what: 'POST in flight' });
    assert.equal(machineTrigger().disabled, true, 'machine Select disabled while submitting');

    // Resolve POST; onCreated throws leaving pendingCreated !== null and submitting === false
    resolvePost();
    await waitFor(() => q('[data-wizard-error]'), { what: 'onCreated failure' });
    await settle(50);
    assert.equal(machineTrigger().disabled, true, 'machine Select stays disabled while pendingCreated is set');
  });
});
