'use strict';
// #4009: a server that has no GET /api/code/harnesses (404 or 405) is asked once per page load, not once per mount, so the
// console shows one miss, not three; "Check again" asks again; a server that has it is read as before.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const HARNESS = { id: 'h1', label: 'Synthetic agent', available: true, reason: null, authModes: ['cli_login'], signedIn: true, localEndpoint: false, version: '1.0.0' };
const asked = (d) => d.requests.filter((r) => r.url.startsWith('/api/code/harnesses')).length;

function handlerFor(state) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { codeHarness: true }, features: [] };
    if (rel === '/api/cli-providers') return { providers: [] };
    if (rel.startsWith('/api/machines')) return { machines: [], health: { machines: {} } };
    if (rel === '/api/code/harnesses') return state.status === 200 ? { harnesses: [HARNESS] } : json({ error: 'Not found' }, state.status);
    return undefined;
  };
}

async function mountCard(d, refresh = 0) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AgentProvidersCard } = await d.ssr('/src/v2/shell/AgentProvidersCard.tsx');
  await d.mount(d.React.createElement(AgentProvidersCard, { refresh }));
}

for (const status of [404, 405]) {
  test(`a server answering ${status} is asked once; later mounts and the other readers do not ask again`, async () => {
    const state = { status };
    await withDom(server, { role: 'member', handler: handlerFor(state) }, async (d) => {
      await mountCard(d);
      await d.waitFor(() => d.q('[data-agent-providers-missing]'), { what: 'missing note' });
      assert.equal(asked(d), 1);
      // The same page mounts the list again (Settings re-opened, a second pane): no second request, same honest note.
      await d.mount(d.React.createElement('div'));
      await mountCard(d);
      await d.waitFor(() => d.q('[data-agent-providers-missing]'), { what: 'missing note again' });
      const { fetchHarnesses } = await d.ssr('/src/shared/harnesses-api.ts');
      await assert.rejects(fetchHarnesses(), (e) => e.status === 404);
      assert.equal(asked(d), 1, 'a known-missing route is not asked again');
    });
  });
}

test('the page\'s "Check again" asks the server again, and reads the list once the server has it', async () => {
  const state = { status: 404 };
  await withDom(server, { role: 'member', handler: handlerFor(state) }, async (d) => {
    await mountCard(d);
    await d.waitFor(() => d.q('[data-agent-providers-missing]'), { what: 'missing note' });
    assert.equal(asked(d), 1);
    state.status = 200;
    await mountCard(d, 1); // the page's "Check again" changes `refresh`
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 1, { what: 'list after a re-check' });
    assert.equal(asked(d), 2);
  });
});

test('a failure that is not "missing" (a 500) is still asked again on the next read', async () => {
  const state = { status: 500 };
  await withDom(server, { role: 'member', handler: handlerFor(state) }, async (d) => {
    const { fetchHarnesses } = await d.ssr('/src/shared/harnesses-api.ts');
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    await assert.rejects(fetchHarnesses(), (e) => e.status === 500);
    state.status = 200;
    assert.equal((await fetchHarnesses()).length, 1);
    assert.equal(asked(d), 2);
  });
});
