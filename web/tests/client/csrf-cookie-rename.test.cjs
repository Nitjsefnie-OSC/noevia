'use strict';
// The server sets a host-locked `__Host-noevia_csrf` cookie over HTTPS while keeping `cowork_csrf` for plain HTTP and
// rollback. The client reads the new name first and falls back to the old one, so writes keep working before, during
// and after that change. What the server receives does not change: the token always goes in the X-CSRF-Token header.
// Synthetic tokens only.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

async function withApi(fn) {
  const { createServer } = require('./vite-ssr-server.cjs');
  const server = await createServer({ configFile: false, root: path.resolve(__dirname, '../..'), server: { middlewareMode: true }, appType: 'custom' });
  const originalFetch = globalThis.fetch;
  const hadDocument = 'document' in globalThis;
  const originalDocument = globalThis.document;
  globalThis.document = { cookie: '' };
  const calls = [];
  globalThis.fetch = async (input, init = {}) => {
    calls.push({ url: typeof input === 'string' ? input : input.url, method: (init.method || 'GET').toUpperCase(), headers: new Headers(init.headers) });
    return new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } });
  };
  try {
    const api = await server.ssrLoadModule('/src/shared/api.ts');
    return await fn({ api, calls, setCookie: (value) => { globalThis.document.cookie = value; } });
  } finally {
    globalThis.fetch = originalFetch;
    if (hadDocument) globalThis.document = originalDocument; else delete globalThis.document;
    await server.close();
  }
}

test('the CSRF token is read from __Host-noevia_csrf first, then from the old cowork_csrf, and always sent as X-CSRF-Token', () => withApi(async ({ api, calls, setCookie }) => {
  const post = async () => { calls.length = 0; await api.apiFetch('/api/synthetic', { method: 'POST', body: '{}' }); return calls[0].headers.get('X-CSRF-Token'); };

  setCookie('cowork_csrf=old-only-token');
  assert.equal(api.csrfToken(), 'old-only-token', 'a server that still sets the old cookie works');
  assert.equal(await post(), 'old-only-token');

  setCookie('__Host-noevia_csrf=new-only-token');
  assert.equal(await post(), 'new-only-token', 'a server that sets only the new cookie works');

  setCookie('cowork_csrf=old-token; __Host-noevia_csrf=new-token');
  assert.equal(await post(), 'new-token', 'during the transition the new cookie wins');

  setCookie('noevia_csrf=wrong-unprefixed-token');
  assert.equal(await post(), null, 'unprefixed noevia_csrf is ignored');

  setCookie('other=1');
  assert.equal(await post(), null, 'no CSRF cookie: no header');

  setCookie('__Host-noevia_csrf=new-token');
  calls.length = 0;
  await api.apiFetch('/api/synthetic');
  assert.equal(calls[0].headers.get('X-CSRF-Token'), null, 'a read sends no token');

  // A malformed percent-encoding never throws, and a present broken new cookie never falls back to the old name.
  setCookie('__Host-noevia_csrf=%E0; cowork_csrf=old-token');
  assert.equal(api.csrfToken(), '', 'broken new cookie is treated as empty without falling back');
  assert.equal(await post(), null);

  setCookie('cowork_csrf=%E0');
  assert.equal(api.csrfToken(), '', 'broken legacy cookie is treated as empty');

  // When the server says old cookie names are off, the old CSRF cookie is ignored.
  api.setLegacyCsrfCookieAllowed(false);
  setCookie('cowork_csrf=old-only-token');
  assert.equal(api.csrfToken(), '', 'legacy cookie ignored once server turns oldCookieNames off');
  assert.equal(await post(), null);
  api.setLegacyCsrfCookieAllowed(true);
}));

test('a 403 invalid CSRF token error tells the user to reload the page', () => withApi(async ({ api }) => {
  const prev = globalThis.fetch;
  globalThis.fetch = async () => new Response(JSON.stringify({ error: 'invalid CSRF token' }), { status: 403, headers: { 'Content-Type': 'application/json' } });
  try {
    await assert.rejects(() => api.postJson('/api/synthetic', {}), /Please reload/);
    await assert.rejects(() => api.putJson('/api/synthetic', {}), /Please reload/);
    await assert.rejects(() => api.readApiJson(new Response(JSON.stringify({ error: 'invalid CSRF token' }), { status: 403 })), /Please reload/);
  } finally {
    globalThis.fetch = prev;
  }
}));
