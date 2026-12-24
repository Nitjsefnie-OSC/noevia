'use strict';
// L47 Models page, second pass: "Routing slots" only where the server has a slot editor (and it really opens it), the older deep links
// land on their own parts, a jump takes focus with it, the roles table keeps its roles when it stacks, and a failed sign-in list retries.
// Synthetic data only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const SERVICES = [{ id: 'chatFast', mode: 'chat', machine: 'local', model: 'model-a' }, { id: 'embedding', mode: 'reindex', machine: 'local', model: 'model-b' }];
const SLOTS = { generation: 1, routingActive: false, slots: [{ slot: 'fast_worker', source: 'seeded', enabled: true, providerId: 'default', driver: 'noevia-engine', modelId: 'model-a', modelKnown: true, policy: { residency: 'resident', devicePin: 'gpu1', minComplexityThreshold: 0, minPromptTokens: 0, idleTtlSeconds: null, overflowOrder: [], plannerDelegateSlot: null, allowUserOverride: true, maxSwapWaitMs: 20000 }, problems: [] }] };

const handler = ({ slots = true, cliFails = () => false, flags = {}, cli = [{ cli: 'claude', state: 'signed_out', runner: 'ready' }] } = {}) => (rel) => {
  if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true, ...flags } };
  if (rel === '/api/providers') return { providers: [] };
  if (rel === '/api/providers/drivers') return { drivers: [] };
  if (rel === '/api/providers/status') return { providers: [] };
  if (rel === '/api/providers/slots') return slots ? SLOTS : json({ error: 'not found' }, 404);
  if (rel === '/api/providers/slots/status') return { checkedAt: 1, slots: [], devices: [] };
  if (rel.startsWith('/api/models/machines')) return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: [] }], services: SERVICES };
  if (rel === '/api/cli-providers') return cliFails() ? json({ error: 'boom' }, 500) : { providers: cli };
  return undefined;
};

async function open(d, { into } = {}) {
  if (into) {
    // A jump measures its section and moves only the pane (L47), or falls back to scrollIntoView where nothing scrolls: either counts as bringing it into view.
    const record = (e) => { const name = e.getAttribute('data-engine-section') ?? e.getAttribute('data-engine-disclosure'); if (name) into.push(name); };
    d.w.HTMLElement.prototype.scrollIntoView = function scrollIntoView() { record(this); };
    const rect = d.w.Element.prototype.getBoundingClientRect;
    d.w.Element.prototype.getBoundingClientRect = function getBoundingClientRect() { record(this); return rect.call(this); };
  }
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  await d.mount(d.React.createElement(EngineSurface));
  await d.settle(200);
}
const hashChanged = async (d) => { await d.act(async () => { d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); }); await d.settle(200); };

test('"Routing slots" opens the slot editor under Provider details', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler() }, async (d) => {
    const into = [];
    await open(d, { into });
    const button = await d.waitFor(() => d.q('[data-roles-change]'), { what: 'the routing button' });
    assert.equal(button.textContent, 'Routing slots');
    await d.click(button);
    await hashChanged(d);
    assert.equal(d.w.location.hash, '#/engine/who');
    await d.waitFor(() => d.q('[data-engine-disclosure="ai"] [data-slots-editor]'), { what: 'the slot editor' });
    assert.equal(into.at(-1), 'ai', 'the disclosure is brought into view');
  });
});

test('a second press brings the editor back, even collapsed and with the address unchanged', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler() }, async (d) => {
    const into = [];
    await open(d, { into });
    await d.click(await d.waitFor(() => d.q('[data-roles-change]'), { what: 'the routing button' }));
    await hashChanged(d);
    await d.waitFor(() => d.q('[data-engine-disclosure="ai"] [data-slots-editor]'), { what: 'the slot editor' });
    await d.click(d.q('[data-jump="roles"]'));
    await d.click(d.q('[data-engine-toggle="ai"]'));
    assert.equal(d.q('[data-slots-editor]'), null, 'collapsed');
    into.length = 0;
    await d.click(d.q('[data-roles-change]'));
    await d.settle(200);
    assert.equal(d.w.location.hash, '#/engine/who');
    assert.ok(d.q('[data-engine-disclosure="ai"] [data-slots-editor]'), 'open again');
    assert.equal(into.at(-1), 'ai', 'and in view');
  });
});

test('a deep link is held in view while the page fills in, until the person scrolls', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/machines', handler: handler() }, async (d) => {
    const watchers = [];
    const Observer = class { constructor(run) { this.run = run; this.el = null; this.live = false; watchers.push(this); } observe(el) { this.el = el; this.live = true; } unobserve() {} disconnect() { this.live = false; } };
    const saved = global.ResizeObserver;
    global.ResizeObserver = Observer; d.w.ResizeObserver = Observer;
    try {
      const into = [];
      await open(d, { into });
      const holding = watchers.filter((w) => w.live && w.el?.hasAttribute('data-engine-unified'));
      assert.equal(holding.length, 1, 'one hold on the page');
      const before = into.length;
      holding[0].run([]);
      assert.equal(into.length, before + 1, 'the page grew: scrolled again');
      assert.equal(into.at(-1), 'machines');
      d.w.dispatchEvent(new d.w.Event('wheel'));
      assert.equal(holding[0].live, false, 'the person scrolled: the hold is over');
    } finally { global.ResizeObserver = saved; }
  });
});

test('one way per provider: the old server sign-in for ChatGPT is offered only where accounts have no sign-in of their own', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler({ flags: { chatgptOAuth: true }, cli: [{ cli: 'codex', state: 'signed_out', runner: 'ready' }] }) }, async (d) => {
    await open(d);
    const row = await d.waitFor(() => d.q('[data-subscription="codex"]'), { what: 'the plan row' });
    assert.match(row.textContent, /ChatGPT \(your subscription\)/);
    await d.settle(200);
    assert.equal(d.q('[data-account="chatgpt"]'), null, 'no second ChatGPT beside it');
  });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler({ flags: { chatgptOAuth: true, cliSignIn: false } }) }, async (d) => {
    await open(d);
    await d.waitFor(() => d.q('[data-account="chatgpt"] h3'), { what: 'the server sign-in, the only way there' });
  });
});

test('a server without slots offers no routing button', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler({ slots: false }) }, async (d) => {
    await open(d);
    await d.waitFor(() => d.q('[data-service="chatFast"]'), { what: 'the roles table' });
    assert.equal(d.q('[data-roles-change]'), null);
  });
});

test('the older deep links land on their own parts of the page', async () => {
  for (const [hash, section] of [['#/engine/connections', 'keys'], ['#/engine/machines', 'machines'], ['#/engine/roles', 'roles']]) {
    await withDom(server, { role: 'admin', hash, handler: handler() }, async (d) => {
      const into = [];
      await open(d, { into });
      assert.equal(into.at(-1), section, hash);
    });
  }
});

test('a jump moves focus to the section, and the roles table keeps its roles', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler() }, async (d) => {
    await open(d);
    await d.click(d.q('[data-jump="keys"]'));
    assert.equal(d.w.document.activeElement, d.q('[data-engine-section="keys"]'));
    const row = await d.waitFor(() => d.q('[data-service="chatFast"]'), { what: 'the roles table' });
    assert.equal(row.getAttribute('role'), 'row');
    assert.equal(row.querySelectorAll('[role="cell"]').length, 3);
    assert.equal(row.closest('table').querySelectorAll('[role="columnheader"]').length, 3);
  });
});

test('a failed subscription list has a way to try again', async () => {
  let failing = true;
  await withDom(server, { role: 'admin', hash: '#/engine', handler: handler({ cliFails: () => failing }) }, async (d) => {
    await open(d);
    const retry = await d.waitFor(() => d.q('[data-subscriptions-retry]'), { what: 'the retry button' });
    failing = false;
    await d.click(retry);
    await d.waitFor(() => d.q('[data-subscription="claude"]'), { what: 'the plan row' });
    assert.equal(d.q('[data-subscriptions-retry]'), null);
  });
});
