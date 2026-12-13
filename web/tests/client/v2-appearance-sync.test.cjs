'use strict';
// Slice 13g-a10: cross-device theme sync via GET/PUT /api/profile/appearance.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('saveAccountTheme PUTs { theme, light, dark } preserving server palettes', async () => {
  const puts = [];
  const handler = (rel, method, body) => {
    if (rel !== '/api/profile/appearance') return undefined;
    if (method === 'GET') return { theme: 'dark', light: 'sage', dark: 'iris' };
    if (method === 'PUT') {
      puts.push(body);
      return body;
    }
    return json({ error: 'method not allowed' }, 405);
  };
  await withDom(server, { handler }, async (d) => {
    const mod = await d.ssr('/src/v2/lib/appearance-import.ts');
    assert.equal(typeof mod.saveAccountTheme, 'function');
    const ok = await mod.saveAccountTheme('u-sync-1', 'light');
    assert.equal(ok, true);
    assert.deepEqual(puts, [{ theme: 'light', light: 'sage', dark: 'iris' }]);
  });
});

test('saveAccountTheme defaults palettes to warm when account has no saved appearance', async () => {
  const puts = [];
  const handler = (rel, method, body) => {
    if (rel !== '/api/profile/appearance') return undefined;
    if (method === 'GET') return new Response('null', { status: 200, headers: { 'content-type': 'application/json' } });
    if (method === 'PUT') { puts.push(body); return body; }
    return undefined;
  };
  await withDom(server, { handler }, async (d) => {
    const { saveAccountTheme } = await d.ssr('/src/v2/lib/appearance-import.ts');
    const ok = await saveAccountTheme('u-sync-2', 'system');
    assert.equal(ok, true);
    assert.deepEqual(puts, [{ theme: 'system', light: 'warm', dark: 'warm' }]);
  });
});

test('saveAccountTheme returns false on server error without throwing', async () => {
  const handler = (rel, method) => {
    if (rel !== '/api/profile/appearance') return undefined;
    if (method === 'GET') return new Response('null', { status: 200, headers: { 'content-type': 'application/json' } });
    return json({ error: 'boom' }, 500);
  };
  await withDom(server, { handler }, async (d) => {
    const { saveAccountTheme } = await d.ssr('/src/v2/lib/appearance-import.ts');
    const ok = await saveAccountTheme('u-sync-3', 'dark');
    assert.equal(ok, false);
  });
});
