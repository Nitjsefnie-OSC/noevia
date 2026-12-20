'use strict';
// #3503 Part 3: Final UI wiring for provider account identity & OpenRouter browser sign-in.
// - Connected card displays "Signed in as {label}" (and org when present) instead of masked key.
// - OpenRouter card offers "Sign in with OpenRouter" alongside "Connect with API key";
//   Anthropic, OpenAI, and Google cards MUST NOT show a browser sign-in button.
// - OpenRouter flow: start -> window.open(url, "_blank", "noopener,noreferrer") -> poll waiting
//   -> poll connected -> reload providers, zero secrets in localStorage/sessionStorage.
// - Cancel stops polling and calls POST /api/providers/openrouter/auth/cancel.
// - Expired and failed states stop polling and show a clean error alert.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server?.close(); });

const baseRoutes = (rel) => {
  if (rel === '/api/features') return { flags: { chatgptOAuth: false } };
  if (rel === '/api/routing') return { mode: 'local', whenSensitive: 'local' };
  if (rel === '/api/models/machines') return { machines: [], services: [], health: { machines: {}, services: {} } };
  return undefined;
};

test('connected provider card displays account.label (with optional org) instead of masked key', async () => {
  const providers = [
    {
      id: 'p-or-1',
      label: 'OpenRouter',
      kind: 'openrouter',
      baseUrl: 'https://openrouter.ai/api/v1/',
      apiKeyMasked: 'sk-or-…9999',
      account: { label: 'sebastian@example.com', org: 'Acme Labs' },
    },
    {
      id: 'p-anth-1',
      label: 'Anthropic',
      kind: 'anthropic',
      baseUrl: 'https://api.anthropic.com/v1/',
      apiKeyMasked: 'sk-ant-…1234',
      account: { label: 'Anthropic Workspace' },
    },
    {
      id: 'p-oai-1',
      label: 'OpenAI',
      kind: 'openai',
      baseUrl: 'https://api.openai.com/v1/',
      apiKeyMasked: 'sk-oai-…4321',
    },
  ];
  const handler = (rel, method = 'GET') => {
    if (rel === '/api/providers' && method === 'GET') return { providers };
    return baseRoutes(rel);
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="openrouter"]'), { timeout: 5000, what: 'openrouter card' });

    const orText = d.q('li[data-account="openrouter"]').textContent || '';
    assert.match(orText, /Signed in as sebastian@example\.com \(Acme Labs\)/, 'shows label and org');
    assert.ok(!orText.includes('sk-or-…9999'), 'does not show masked key when account.label is present');

    const anthText = d.q('li[data-account="anthropic"]').textContent || '';
    assert.match(anthText, /Signed in as Anthropic Workspace/, 'shows label without org');
    assert.ok(!anthText.includes('sk-ant-…1234'), 'hides masked key when account.label is present');

    const oaiText = d.q('li[data-account="openai"]').textContent || '';
    assert.match(oaiText, /sk-oai-…4321/, 'falls back to masked key when account is absent');
  });
});

test('only OpenRouter offers browser sign-in; Anthropic, OpenAI, and Google stay API-key-only', async () => {
  const handler = (rel, method = 'GET') => {
    if (rel === '/api/providers' && method === 'GET') return { providers: [] };
    return baseRoutes(rel);
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="openrouter"] button'), { timeout: 5000, what: 'openrouter buttons' });

    const buttonLabels = (kind) =>
      [...d.qa(`li[data-account="${kind}"] button`)].map((b) => (b.textContent || '').trim());

    assert.ok(buttonLabels('openrouter').some((l) => /Sign in with OpenRouter/i.test(l)), 'OpenRouter has browser sign-in');
    assert.ok(buttonLabels('openrouter').some((l) => /Connect with API key/i.test(l)), 'OpenRouter keeps API key connect');

    for (const kind of ['anthropic', 'openai', 'google']) {
      const labels = buttonLabels(kind);
      assert.ok(!labels.some((l) => /Sign in with/i.test(l)), `${kind} must NOT offer browser sign-in`);
      assert.ok(labels.some((l) => /Connect with API key/i.test(l)), `${kind} keeps API key connect`);
    }
  });
});

test('OpenRouter browser sign-in: start -> window.open -> poll waiting -> poll connected -> reload providers', async () => {
  const seen = [];
  const openCalls = [];
  let connected = false;
  let pollCount = 0;
  let providersGetCount = 0;

  const handler = (rel, method = 'GET', body) => {
    seen.push({ method, rel, body });
    if (rel === '/api/providers' && method === 'GET') {
      providersGetCount += 1;
      return {
        providers: connected
          ? [{
              id: 'p-or-new',
              label: 'OpenRouter',
              kind: 'openrouter',
              baseUrl: 'https://openrouter.ai/api/v1/',
              account: { label: 'or-user@example.com' },
            }]
          : [],
      };
    }
    if (rel === '/api/providers/openrouter/auth/start' && method === 'POST') {
      return {
        flowId: 'flow-123',
        interaction: { type: 'browser', url: 'https://openrouter.ai/auth?callback_url=https://noevia.test/cb&code_challenge=abc' },
      };
    }
    if (rel === '/api/providers/openrouter/auth/poll' && method === 'POST') {
      pollCount += 1;
      if (pollCount === 1) return { state: 'waiting' };
      connected = true;
      return { state: 'connected', providerId: 'p-or-new', account: { label: 'or-user@example.com' } };
    }
    return baseRoutes(rel);
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    d.w.localStorage.clear();
    d.w.sessionStorage.clear();
    d.w.open = (...args) => { openCalls.push(args); return null; };

    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="openrouter"] button'), { timeout: 5000, what: 'openrouter card' });
    const lsBefore = JSON.stringify(d.w.localStorage);
    const ssBefore = JSON.stringify(d.w.sessionStorage);
    const getsBeforeStart = providersGetCount;

    const btn = [...d.qa('li[data-account="openrouter"] button')].find((b) => /Sign in with OpenRouter/i.test(b.textContent || ''));
    assert.ok(btn, 'Sign in with OpenRouter button exists');
    await d.click(btn);

    await d.waitFor(() => d.q('li[data-account="openrouter"] [role="status"]'), { timeout: 5000, what: 'waiting status' });
    assert.equal(openCalls.length, 1, 'opened browser tab once');
    assert.equal(openCalls[0][0], 'https://openrouter.ai/auth?callback_url=https://noevia.test/cb&code_challenge=abc');
    assert.equal(openCalls[0][1], '_blank');
    assert.equal(openCalls[0][2], 'noopener,noreferrer');

    await d.waitFor(() => connected && (d.q('li[data-account="openrouter"]').textContent || '').includes('Signed in as or-user@example.com'), {
      timeout: 6000,
      what: 'connected account identity rendered after polling',
    });

    const polls = seen.filter((r) => r.method === 'POST' && r.rel === '/api/providers/openrouter/auth/poll');
    assert.equal(polls.length, 2, 'polled waiting then connected');
    assert.equal(polls[0].body.flowId, 'flow-123');
    assert.ok(providersGetCount > getsBeforeStart, 'reloaded providers after connect');

    assert.equal(JSON.stringify(d.w.localStorage), lsBefore, 'zero keys written to localStorage');
    assert.equal(JSON.stringify(d.w.sessionStorage), ssBefore, 'zero keys written to sessionStorage');
  });
});

test('OpenRouter browser sign-in cancel stops polling and calls cancel endpoint', async () => {
  const seen = [];
  const handler = (rel, method = 'GET', body) => {
    seen.push({ method, rel, body });
    if (rel === '/api/providers' && method === 'GET') return { providers: [] };
    if (rel === '/api/providers/openrouter/auth/start' && method === 'POST') {
      return { flowId: 'flow-cancel', interaction: { type: 'browser', url: 'https://openrouter.ai/auth' } };
    }
    if (rel === '/api/providers/openrouter/auth/poll' && method === 'POST') return { state: 'waiting' };
    if (rel === '/api/providers/openrouter/auth/cancel' && method === 'POST') return { ok: true };
    return baseRoutes(rel);
  };

  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    d.w.open = () => null;

    const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
    await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
    await d.waitFor(() => d.q('li[data-account="openrouter"] button'), { timeout: 5000, what: 'openrouter card' });

    const signInBtn = [...d.qa('li[data-account="openrouter"] button')].find((b) => /Sign in with OpenRouter/i.test(b.textContent || ''));
    await d.click(signInBtn);
    await d.waitFor(() => d.q('li[data-account="openrouter"] [role="status"] button'), { timeout: 5000, what: 'cancel button' });

    await d.click(d.q('li[data-account="openrouter"] [role="status"] button'));
    await d.waitFor(() => seen.some((r) => r.method === 'POST' && r.rel === '/api/providers/openrouter/auth/cancel'), { timeout: 5000, what: 'cancel call' });
    const cancelCall = seen.find((r) => r.method === 'POST' && r.rel === '/api/providers/openrouter/auth/cancel');
    assert.equal(cancelCall.body.flowId, 'flow-cancel');
    assert.equal(d.q('li[data-account="openrouter"] [role="status"]'), null, 'waiting row dismissed');
    assert.ok([...d.qa('li[data-account="openrouter"] button')].some((b) => /Sign in with OpenRouter/i.test(b.textContent || '')), 'sign-in button restored');
  });
});

test('OpenRouter browser sign-in expired and failed states show clean error alerts', async () => {
  for (const [state, expected] of [
    ['expired', /expired/i],
    ['failed', /could not be completed/i],
  ]) {
    const handler = (rel, method = 'GET') => {
      if (rel === '/api/providers' && method === 'GET') return { providers: [] };
      if (rel === '/api/providers/openrouter/auth/start' && method === 'POST') {
        return { flowId: `flow-${state}`, interaction: { type: 'browser', url: 'https://openrouter.ai/auth' } };
      }
      if (rel === '/api/providers/openrouter/auth/poll' && method === 'POST') return { state };
      return baseRoutes(rel);
    };

    await withDom(server, { role: 'admin', hash: '#/engine/connections', handler }, async (d) => {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      d.w.open = () => null;

      const { Connections } = await d.ssr('/src/v2/surfaces/EngineConnections.tsx');
      await d.mount(d.React.createElement(Connections, { isAdmin: true, models: [], roles: null }));
      await d.waitFor(() => d.q('li[data-account="openrouter"] button'), { timeout: 5000, what: 'openrouter card' });

      const signInBtn = [...d.qa('li[data-account="openrouter"] button')].find((b) => /Sign in with OpenRouter/i.test(b.textContent || ''));
      await d.click(signInBtn);
      await d.waitFor(() => d.q('li[data-account="openrouter"] [role="alert"]'), { timeout: 5000, what: `${state} alert` });
      assert.match(d.q('li[data-account="openrouter"] [role="alert"]').textContent || '', expected);
      assert.equal(d.q('li[data-account="openrouter"] [role="status"]'), null, 'waiting state cleared');
    });
  }
});
