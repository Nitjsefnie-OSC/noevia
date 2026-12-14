'use strict';
// Engine > Live is its own chunk: it is fetched the first time Live is opened and never while the `engineView` switch is off (R9 of the review of #197).
// jsdom through Vite SSR; a module the page really asked for has been transformed by the server, one it never asked for has not.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '..', '..', 'src', 'v2');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LIVE = '/src/v2/surfaces/EngineLive.tsx';
/** Has the dev server been asked for this module (static or dynamic import) since it started? */
const requested = (url) => {
  const mod = server.moduleGraph.urlToModuleMap.get(url);
  return Boolean(mod && (mod.ssrTransformResult || mod.transformResult || mod.ssrModule));
};

const handler = (flag) => (rel) => {
  const p = rel.split('?')[0];
  if (p === '/api/features') return { flags: { engineView: flag } };
  if (p === '/api/models/installed') return [{ name: 'synth-chat-big', sizeGB: 17.1, loaded: true, labels: [], maxContext: 131072, suggested: false }];
  if (p === '/api/auto-roles') return { configured: true, roles: {} };
  if (p === '/api/stats') return { up: true, tokensPerSecond: 12, timeToFirstToken: 0.4, requestCount: 1, vramGb: 10 };
  if (p === '/api/models/machines') return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }], services: [], health: { services: {}, machines: { local: 'up' } } };
  if (p === '/api/models/inference-budget') return { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96 };
  if (p === '/api/models/assignments') return { admin: true, services: [] };
  return undefined;
};

test('the source loads EngineLive through the lazy helper, with no static import of it', () => {
  const engine = fs.readFileSync(path.join(V2, 'surfaces', 'Engine.tsx'), 'utf8');
  assert.match(engine, /const EngineLive = lazyNamed\(\(\) => import\('\.\/EngineLive'\), 'EngineLive'\)/);
  assert.doesNotMatch(engine, /^import \{[^}]*\} from '\.\/EngineLive';/m, 'no static import');
  assert.match(engine, /<Later><EngineLive /, 'wrapped so a slow connection shows the Loading note');
});

test('switch off: the Live chunk is never requested, and the Engine page is still fine', async () => {
  assert.equal(requested(LIVE), false, 'nothing has asked for it yet (this file has its own server)');
  await withDom(server, { role: 'admin', hash: '#/engine/live', handler: handler(false) }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.waitFor(() => d.q('[data-section="models"][aria-current="page"]'), { what: 'the model list is open' });
    await d.settle(100);
    assert.ok(d.q('[data-section="models"][aria-current="page"]'), 'the model list is open');
    assert.equal(d.q('[data-engine-live]'), null);
    assert.equal(requested(LIVE), false, 'the Live chunk was never requested with the switch off');
  });
});

test('switch on: the chunk is requested only when Live is opened, and the section then renders', async () => {
  // This runs after the switch-off test above on the same server, so a request here is one made for this page.
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler(true) }, async (d) => {
    const { clearRequestCache } = await d.ssr('/src/shared/request-cache.ts');
    clearRequestCache();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.waitFor(() => d.q('[data-section="live"]'), { what: 'the Live button is there' });
    await d.settle(100);
    assert.ok(d.q('[data-section="live"]'), 'the Live button is there');
    assert.equal(requested(LIVE), false, 'on the model list the chunk is still not fetched');
    await d.click(d.q('[data-section="live"]'));
    await d.waitFor(() => d.q('[data-engine-live]'), { timeout: 60000, what: 'Live renders once its chunk has arrived' });
    assert.ok(d.q('[data-engine-live]'), 'Live renders once its chunk has arrived');
    assert.equal(requested(LIVE), true, 'opening Live fetched the chunk');
  });
});
