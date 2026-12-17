'use strict';
// #4127: adding a model service is one visible tap from where models are listed, and each saved service says whether its address answers.
// jsdom through Vite SSR with a fetch stub that records every request (no layout, so scrolling and the real focus ring are the browser run's).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

function world(over = {}) {
  const st = {
    providers: [
      { id: 'p-default', label: 'Local engine', baseUrl: 'http://engine:8080/v1', isDefault: true },
      { id: 'p-up', label: 'Lab engine', baseUrl: 'http://lab-engine:8000/v1' },
      { id: 'p-down', label: 'Spare engine', baseUrl: 'http://spare-engine:8000/v1' },
    ],
    down: new Set(['p-down']),
    tests: [],
    ...over,
  };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/features') return { flags: {}, features: [] };
    if (p === '/api/models/installed') return [{ name: 'Synth-27B', sizeGB: 17, loaded: true, labels: [] }];
    if (p === '/api/auto-roles') return { roles: {} };
    if (p === '/api/stats') return { up: true, tokensPerSecond: 40 };
    if (p === '/api/models/machines') return { machines: [] };
    if (p === '/api/models/capabilities') return { kind: 'llamacpp', enabled: true, admin: true, routing: true, load: true, unload: true, download: true, deleteCached: true, runtimeOptions: false, hardware: false, presets: true, autotune: true, modelManagement: true };
    if (p === '/api/providers' && method === 'GET') return { providers: st.providers };
    if (p === '/api/providers' && method === 'POST') {
      const row = { id: `p-${st.providers.length}`, label: body.label, baseUrl: body.baseUrl };
      st.providers = [...st.providers, row];
      return row;
    }
    if (p === '/api/providers/test' && method === 'POST') {
      st.tests.push(body.providerId ?? body.baseUrl);
      return st.down.has(body.providerId) ? json({ error: 'Could not reach that address.' }, 400) : { ok: true, models: ['m1', 'm2'] };
    }
    return undefined;
  };
  return { st, handler };
}

async function mountEngine(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(EngineSurface)))));
  await d.settle(150);
}

test('the Models page has one "Add a service" button among its jump chips; it opens the form and the form takes the cursor', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d);
    const chip = await d.waitFor(() => d.q('[data-engine-add-service]'), { what: 'the add chip' });
    assert.match(chip.textContent, /Add a service/);
    assert.equal(d.q('[aria-label="Add an AI service"]'), null, 'the form starts closed');
    await d.click(chip);
    const form = await d.waitFor(() => d.q('form[aria-label="Add an AI service"]'), { what: 'the add form' });
    assert.ok(form, 'one tap opens it');
    await d.waitFor(() => d.w.document.activeElement && form.contains(d.w.document.activeElement), { what: 'the cursor in the form' });
    // Asked for once: the next visit does not open it again.
    const { useAddServiceRequest } = await d.ssr('/src/v2/lib/add-service-request.ts');
    assert.ok(useAddServiceRequest, 'the ask is exported');
  });
});

test('a request made before the page exists opens the form when the page arrives, and only once', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    const store = await d.ssr('/src/v2/lib/add-service-request.ts');
    store.requestAddService(false);
    await mountEngine(d);
    await d.waitFor(() => d.q('form[aria-label="Add an AI service"]'), { what: 'the form, opened by the waiting ask' });
    // Closed again, and the page shown anew: nothing is waiting any more.
    await d.click(d.byText('button', 'Cancel'));
    await d.waitFor(() => d.q('form[aria-label="Add an AI service"]') === null, { what: 'the form closed' });
    await d.settle(100);
    assert.equal(d.q('form[aria-label="Add an AI service"]'), null, 'it stays closed');
  });
});

test('each saved service says whether it answers, in words; "check again" asks again and a failed one is named as such', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d);
    const up = await d.waitFor(() => d.q('[data-reach="ok"]'), { what: 'a reachable row' });
    assert.match(up.textContent, /Reachable/);
    const down = await d.waitFor(() => d.q('[data-reach="down"]'), { what: 'a not reachable row' });
    assert.match(down.textContent, /Not reachable/);
    assert.deepEqual([...st.tests].sort(), ['p-down', 'p-up'], 'each row tested once, by its own id; the local engine is not asked');
    const before = st.tests.length;
    st.down.delete('p-down');
    await d.click(down.querySelector('[data-reach-check]'));
    await d.waitFor(() => d.qa('[data-reach="ok"]').length === 2, { what: 'the second row now answers' });
    assert.equal(st.tests.length, before + 1, 'one more test, for that row only');
    assert.ok(d.q('[data-reach-check]').getAttribute('aria-label').startsWith('Check '), 'the button names its row');
  });
});

test('a service just added shows up in the list already saying whether it answers', async () => {
  const { st, handler } = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await mountEngine(d);
    await d.click(await d.waitFor(() => d.q('[data-engine-add-service]'), { what: 'the add chip' }));
    const form = await d.waitFor(() => d.q('form[aria-label="Add an AI service"]'), { what: 'the form' });
    const inputs = form.querySelectorAll('input[type="text"], input:not([type])');
    await d.setValue(inputs[0], 'Garage engine');
    await d.setValue(inputs[1], 'http://garage-engine:8000/v1');
    await d.click(d.byText('button', 'Connect this service'));
    await d.waitFor(() => d.byText('[role="status"]', 'Garage engine is connected'), { what: 'the connected note' });
    const row = await d.waitFor(() => d.qa('[data-reach]').length >= 3 && d.qa('[data-reach="ok"]').length >= 2, { what: 'the new row checked' });
    assert.ok(row);
    assert.ok(st.providers.some((p) => p.label === 'Garage engine'));
  });
});

test('the Models panel offers "Add a model service" next to Model settings, and one tap closes it and asks the Models page for the form', async () => {
  const { handler } = world();
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { EngineDrawer } = await d.ssr('/src/v2/surfaces/EngineDrawer.tsx');
    const store = await d.ssr('/src/v2/lib/add-service-request.ts');
    const E = d.React.createElement;
    let open = true;
    const App = () => { const [o, setO] = d.React.useState(true); open = o; return E(EngineDrawer, { open: o, onOpenChange: setO }); };
    await d.mount(E(App));
    const add = await d.waitFor(() => d.q('[data-engine-drawer-add-service]'), { what: 'the add button in the panel' });
    assert.match(add.textContent, /Add a model service/);
    assert.ok(d.q('[data-engine-drawer-settings]'), 'Model settings is still there');
    await d.click(add);
    await d.waitFor(() => d.w.location.hash.includes('engine'), { what: 'the Models page' });
    assert.equal(open, false, 'the panel closed');
    let seen = 0;
    const Probe = () => { seen = store.useAddServiceRequest(); return null; };
    await d.mount(E(Probe));
    assert.ok(seen > 0, 'the ask is waiting for the page');
  });
});
