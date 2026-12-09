'use strict';
// S3a AI Providers residuals (#270): R1 driver icons, R3 availability 404/405 + retry + single fetch,
// R4 status fetch error + Retry + Unknown status, R5 version prefix + 30s relative tick,
// R6 Intl.RelativeTimeFormat + features.item.aiProviders in all 9 locales.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ts = require('typescript');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const ROOT = path.join(__dirname, '..', '..');
const SETTINGS_LOCALES = ['en-GB', 'de-DE', 'es-ES', 'fr-FR', 'it-IT', 'nb-NO', 'nl-NL', 'pt-BR', 'sv-SE'];

function loadSettingsCatalogue(locale) {
  const file = path.join(ROOT, 'src', 'shared', 'i18n', 'settings', `${locale}.ts`);
  const code = ts.transpileModule(fs.readFileSync(file, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const exp = {};
  vm.runInNewContext(code, { exports: exp, require: () => ({}) });
  return Object.values(exp).find((v) => v && typeof v === 'object') || {};
}

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MACHINES_PAYLOAD = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', host: 'apphost', address: '127.0.0.1', services: [] },
  ],
  services: [],
  health: { machines: { web: 'up' } },
};

test('R1: chatgpt/gemini map to sparkles and anthropic/openai/openrouter map to cloud', async () => {
  const drivers = {
    drivers: [
      { id: 'chatgpt', label: 'Account', icon: 'chatgpt', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false },
      { id: 'gemini', label: 'Cloud A', icon: 'gemini', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
      { id: 'anthropic', label: 'Cloud B', icon: 'anthropic', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
      { id: 'openai', label: 'Cloud C', icon: 'openai', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
      { id: 'openrouter', label: 'Cloud D', icon: 'openrouter', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: true },
    ],
  };
  const providers = {
    providers: drivers.drivers.map((d) => ({
      id: `p-${d.id}`,
      label: `Provider ${d.id}`,
      baseUrl: 'https://api.example.test/v1',
      driver: d.id,
      machineId: 'web',
    })),
  };
  const status = {
    providers: providers.providers.map((p) => ({
      id: p.id,
      status: 'ready',
      checkedAt: Date.now(),
      models: [],
    })),
  };

  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return providers;
    if (rel === '/api/providers/drivers') return drivers;
    if (rel === '/api/providers/status') return status;
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-provider-row="p-chatgpt"]'), { what: 'driver rows' });

    for (const id of ['chatgpt', 'gemini']) {
      const row = q(`[data-provider-row="p-${id}"]`);
      assert.ok(row.querySelector('svg.lucide-sparkles'), `${id} should render sparkles icon`);
      assert.equal(row.querySelector('svg.lucide-plug'), null, `${id} should not fall back to plug`);
    }
    for (const id of ['anthropic', 'openai', 'openrouter']) {
      const row = q(`[data-provider-row="p-${id}"]`);
      assert.ok(row.querySelector('svg.lucide-cloud'), `${id} should render cloud icon`);
      assert.equal(row.querySelector('svg.lucide-plug'), null, `${id} should not fall back to plug`);
    }
  });
});

test('R3: 405 settles unavailable immediately without retries', async () => {
  let statusCalls = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/providers/status') {
      statusCalls += 1;
      return json({ error: 'method not allowed' }, 405);
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable, useAiProbeSettled } = await ssr('/src/v2/data/ai-availability.tsx');

    function Probe() {
      const avail = useAiAvailable();
      const settled = useAiProbeSettled();
      return React.createElement('span', { 'data-avail': String(avail), 'data-settled': String(settled) });
    }

    await mount(React.createElement(AiAvailabilityProvider, { retryDelaysMs: [10, 20] }, React.createElement(Probe)));
    await waitFor(() => q('[data-settled="true"]'), { what: '405 settled' });

    assert.equal(q('[data-avail]').getAttribute('data-avail'), 'false');
    assert.equal(statusCalls, 1);
  });
});

test('R3: transient 5xx retries with backoff and recovers when subsequent attempt succeeds', async () => {
  let statusCalls = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/providers/status') {
      statusCalls += 1;
      if (statusCalls === 1) return json({ error: 'temporary' }, 503);
      return { providers: [] };
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable, useAiProbeSettled } = await ssr('/src/v2/data/ai-availability.tsx');

    function Probe() {
      const avail = useAiAvailable();
      const settled = useAiProbeSettled();
      return React.createElement('span', { 'data-avail': String(avail), 'data-settled': String(settled) });
    }

    await mount(React.createElement(AiAvailabilityProvider, { retryDelaysMs: [10, 20] }, React.createElement(Probe)));
    await waitFor(() => q('[data-settled="true"]'), { what: 'retry recovery settled' });

    assert.equal(q('[data-avail]').getAttribute('data-avail'), 'true');
    assert.equal(statusCalls, 2);
  });
});

test('R3: persistent 5xx exhausts retries (initial + 2) then settles unavailable', async () => {
  let statusCalls = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers/drivers') return { drivers: [] };
    if (rel === '/api/providers/status') {
      statusCalls += 1;
      return json({ error: 'down' }, 500);
    }
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider, useAiAvailable, useAiProbeSettled } = await ssr('/src/v2/data/ai-availability.tsx');

    function Probe() {
      const avail = useAiAvailable();
      const settled = useAiProbeSettled();
      return React.createElement('span', { 'data-avail': String(avail), 'data-settled': String(settled) });
    }

    await mount(React.createElement(AiAvailabilityProvider, { retryDelaysMs: [10, 20] }, React.createElement(Probe)));
    await waitFor(() => q('[data-settled="true"]'), { what: 'retries exhausted' });

    assert.equal(q('[data-avail]').getAttribute('data-avail'), 'false');
    assert.equal(statusCalls, 3);
  });
});

test('R3: AiAvailabilityProvider + AiSurface share cached /drivers and /status requests (no double fetch)', async () => {
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: [{ id: 'p1', label: 'P1', baseUrl: 'http://localhost', driver: 'noevia-engine', machineId: 'web' }] };
    if (rel === '/api/providers/drivers') return { drivers: [{ id: 'noevia-engine', label: 'Engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }] };
    if (rel === '/api/providers/status') return { providers: [{ id: 'p1', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, requests, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { AiAvailabilityProvider } = await ssr('/src/v2/data/ai-availability.tsx');
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(
      React.createElement(AiAvailabilityProvider, null,
        React.createElement(TooltipProvider, null,
          React.createElement(AiSurface),
        ),
      ),
    );
    await waitFor(() => q('[data-provider-row="p1"]'), { what: 'provider row rendered' });

    const driverCalls = requests.filter((r) => r.url === '/api/providers/drivers').length;
    const statusCalls = requests.filter((r) => r.url === '/api/providers/status').length;
    assert.equal(driverCalls, 1, 'expected exactly 1 /api/providers/drivers request');
    assert.equal(statusCalls, 1, 'expected exactly 1 /api/providers/status request');
  });
});

test('R4: non-404 status failure shows inline error with Retry and unknown status without red dots', async () => {
  let statusCalls = 0;
  const handler = (rel) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
    if (rel === '/api/providers') return { providers: [{ id: 'p1', label: 'P1', baseUrl: 'http://localhost', driver: 'noevia-engine', machineId: 'web' }] };
    if (rel === '/api/providers/drivers') return { drivers: [{ id: 'noevia-engine', label: 'Engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }] };
    if (rel === '/api/providers/status') {
      statusCalls += 1;
      if (statusCalls === 1) return json({ error: 'Status backend down' }, 502);
      return { providers: [{ id: 'p1', status: 'ready', checkedAt: Date.now(), models: [] }] };
    }
    if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
    return undefined;
  };

  await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, click, q }) => {
    (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
    const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

    await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
    await waitFor(() => q('[data-status-error]'), { what: 'inline status error' });

    const row = q('[data-provider-row="p1"]');
    assert.match(row.textContent, /Status unknown/);
    assert.doesNotMatch(row.textContent, /Unavailable/);
    assert.equal(row.querySelector('[data-status-dot]'), null, 'unknown status must not show red dot');

    await click(q('[data-status-error] button'));
    await waitFor(() => !q('[data-status-error]') && /Available/.test(q('[data-provider-row="p1"]').textContent), { what: 'status recovered on retry' });
  });
});

test('R5: formatProviderVersion prefixes semver only and leaves commit hashes alone', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: () => ({ flags: {} }) }, async ({ ssr }) => {
    const { formatProviderVersion } = await ssr('/src/v2/lib/provider-status.ts');
    assert.equal(formatProviderVersion('1.2.3'), 'v1.2.3');
    assert.equal(formatProviderVersion('2.0'), 'v2.0');
    assert.equal(formatProviderVersion('v1.2.3'), 'v1.2.3');
    assert.equal(formatProviderVersion('5f60181'), '5f60181');
    assert.equal(formatProviderVersion('abcdef1'), 'abcdef1');
    assert.equal(formatProviderVersion(''), null);
    assert.equal(formatProviderVersion(null), null);
  });
});

test('R5: AiSurface updates relative checked time on a 30s interval and clears it on unmount', async () => {
  const realNow = Date.now;
  const realSetInterval = globalThis.setInterval;
  const realClearInterval = globalThis.clearInterval;
  let fakeNow = 1_700_000_000_000;
  const intervals = [];
  const cleared = [];

  Date.now = () => fakeNow;
  globalThis.setInterval = (fn, ms, ...args) => {
    const handle = { fn, ms, args };
    intervals.push(handle);
    return handle;
  };
  globalThis.clearInterval = (handle) => {
    cleared.push(handle);
  };

  try {
    const checkedAt = fakeNow - 55_000;
    const handler = (rel) => {
      if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true } };
      if (rel === '/api/providers') return { providers: [{ id: 'p1', label: 'P1', baseUrl: 'http://localhost', driver: 'noevia-engine', machineId: 'web' }] };
      if (rel === '/api/providers/drivers') return { drivers: [{ id: 'noevia-engine', label: 'Engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }] };
      if (rel === '/api/providers/status') return { providers: [{ id: 'p1', status: 'ready', checkedAt, models: [] }] };
      if (rel === '/api/models/machines') return MACHINES_PAYLOAD;
      return undefined;
    };

    await withDom(server, { role: 'admin', hash: '#/ai', handler }, async ({ React, ssr, mount, waitFor, q, act }) => {
      (await ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { TooltipProvider } = await ssr('/src/v2/components/ui/tooltip.tsx');
      const { AiSurface } = await ssr('/src/v2/surfaces/Ai.tsx');

      await mount(React.createElement(TooltipProvider, null, React.createElement(AiSurface)));
      await waitFor(() => q('[data-providers-checked]'), { what: 'checked time' });
      assert.match(q('[data-providers-checked]').textContent, /Checked just now/);

      const tick = intervals.find((i) => i.ms === 30_000);
      assert.ok(tick, 'expected 30_000ms interval to be registered');

      fakeNow += 70_000;
      await act(async () => { tick.fn(...tick.args); });
      await waitFor(() => /Checked 2 minutes ago/.test(q('[data-providers-checked]').textContent), { what: 'ticked to 2 minutes ago' });

      await mount(null);
      assert.ok(cleared.includes(tick), 'expected 30_000ms interval to be cleared on unmount');
    });
  } finally {
    Date.now = realNow;
    globalThis.setInterval = realSetInterval;
    globalThis.clearInterval = realClearInterval;
  }
});

test('R6: formatCheckedRelative uses Intl.RelativeTimeFormat on active locale and keeps just-now key', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: () => ({ flags: {} }) }, async ({ ssr }) => {
    const { formatCheckedRelative } = await ssr('/src/v2/lib/provider-status.ts');
    const { translate } = await ssr('/src/v2/i18n/registry.ts');

    const now = 1_700_000_000_000;
    const makeT = (locale) => {
      const fn = (key, params) => translate(locale, key, params);
      fn.locale = locale;
      return fn;
    };

    const tEn = makeT('en-GB');
    assert.equal(formatCheckedRelative(now - 10_000, now, tEn), 'Checked just now');
    assert.equal(formatCheckedRelative(now - 120_000, now, tEn), 'Checked 2 minutes ago');
    assert.equal(formatCheckedRelative(now - 7_200_000, now, tEn), 'Checked 2 hours ago');
    assert.equal(formatCheckedRelative(now - 259_200_000, now, tEn), 'Checked 3 days ago');
    assert.doesNotMatch(formatCheckedRelative(now - 120_000, now, tEn), /\b2m\b/);
  });
});

test('R6: features.item.aiProviders.label and description exist in all 9 settings catalogues', () => {
  for (const locale of SETTINGS_LOCALES) {
    const cat = loadSettingsCatalogue(locale);
    assert.equal(typeof cat['features.item.aiProviders.label'], 'string', `${locale} missing label`);
    assert.ok(cat['features.item.aiProviders.label'].trim().length > 0, `${locale} empty label`);
    assert.equal(typeof cat['features.item.aiProviders.description'], 'string', `${locale} missing description`);
    assert.ok(cat['features.item.aiProviders.description'].trim().length > 0, `${locale} empty description`);
  }
});
