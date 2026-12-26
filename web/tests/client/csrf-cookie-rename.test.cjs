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

const OLD_TOK = 'A'.repeat(43);
const NEW_TOK = 'B'.repeat(43);
const OTHER_TOK = 'C'.repeat(43);

test('the CSRF token is read from __Host-noevia_csrf first, then from the old cowork_csrf, and always sent as X-CSRF-Token', () => withApi(async ({ api, calls, setCookie }) => {
  const post = async () => { calls.length = 0; await api.apiFetch('/api/synthetic', { method: 'POST', body: '{}' }); return calls[0].headers.get('X-CSRF-Token'); };

  setCookie(`cowork_csrf=${OLD_TOK}`);
  assert.equal(api.csrfToken(), OLD_TOK, 'a server that still sets the old cookie works');
  assert.equal(await post(), OLD_TOK);

  setCookie(`__Host-noevia_csrf=${NEW_TOK}`);
  assert.equal(await post(), NEW_TOK, 'a server that sets only the new cookie works');

  setCookie(`cowork_csrf=${OLD_TOK}; __Host-noevia_csrf=${NEW_TOK}`);
  assert.equal(await post(), NEW_TOK, 'during the transition the new cookie wins');

  setCookie(`noevia_csrf=${OTHER_TOK}`);
  assert.equal(await post(), null, 'unprefixed noevia_csrf is ignored');

  setCookie('other=1');
  assert.equal(await post(), null, 'no CSRF cookie: no header');

  setCookie(`__Host-noevia_csrf=${NEW_TOK}`);
  calls.length = 0;
  await api.apiFetch('/api/synthetic');
  assert.equal(calls[0].headers.get('X-CSRF-Token'), null, 'a read sends no token');

  // Odd, malformed, empty, oversized, and duplicate values never throw and never fall back to the old cookie.
  for (const bad of ['%E0', '%E2%9C%93', '%0A', '', 'a'.repeat(10000), 'short-token']) {
    setCookie(`__Host-noevia_csrf=${bad}; cowork_csrf=${OLD_TOK}`);
    assert.equal(api.csrfToken(), '', `bad new cookie (${bad.slice(0, 12)}) must be empty without falling back`);
    assert.equal(await post(), null);
    // Sign-in still proceeds without throwing and without sending X-CSRF-Token.
    calls.length = 0;
    await api.passwordLogin('qa-user', 'qa-pass');
    assert.equal(calls[0].headers.get('X-CSRF-Token'), null, `sign-in must send no X-CSRF-Token (${bad.slice(0, 12)})`);
  }

  // Doubled new cookie name is refused without falling back.
  setCookie(`__Host-noevia_csrf=${NEW_TOK}; __Host-noevia_csrf=${OTHER_TOK}; cowork_csrf=${OLD_TOK}`);
  assert.equal(api.csrfToken(), '', 'doubled new cookie must be empty without falling back');
  assert.equal(await post(), null);

  // Even with a valid old cookie, signed-out sign-in calls never send X-CSRF-Token.
  setCookie(`cowork_csrf=${OLD_TOK}`);
  calls.length = 0;
  await api.passwordLogin('qa-user', 'qa-pass');
  assert.equal(calls[0].headers.get('X-CSRF-Token'), null, 'sign-in never reads/sends old CSRF cookie');

  // When the server says old cookie names are off, the old CSRF cookie is ignored.
  api.setLegacyCsrfCookieAllowed(false);
  setCookie(`cowork_csrf=${OLD_TOK}`);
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
