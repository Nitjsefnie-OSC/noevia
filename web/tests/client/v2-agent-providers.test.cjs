'use strict';
// Settings > Providers > Coding agents (redesign slice 03): the coding-agent harnesses read from GET /api/code/harnesses, read only.
// Every state the inventory can express is shown in plain words; nothing is invented (no account, plan or quota), no raw reason code or
// token path appears, the section is honest when the server has no harnesses, and "Check again" re-reads the inventory.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const HARNESSES = [
  { id: 'h-in', label: 'Synthetic agent A', available: true, reason: null, authModes: ['cli_login'], signedIn: true, localEndpoint: false, version: '1.2.3' },
  { id: 'h-out', label: 'Synthetic agent B', available: true, reason: null, authModes: ['cli_login', 'api_key'], signedIn: false, localEndpoint: false, version: '0.9.0' },
  { id: 'h-local', label: 'Synthetic local agent', available: true, reason: null, authModes: ['local'], signedIn: false, localEndpoint: true, version: '' },
  { id: 'h-off', label: 'Synthetic pinned agent', available: false, reason: 'cannot_pin', authModes: ['cli_login'], signedIn: false, localEndpoint: false, version: '2.0.0' },
  { id: 'h-odd', label: 'Synthetic odd agent', available: false, reason: 'some_new_code', authModes: ['weird_mode'], signedIn: false, localEndpoint: false, version: '' },
];

function handlerFor({ harnesses = HARNESSES, flag = true, harnessStatus = 200, counter } = {}) {
  return (rel) => {
    if (rel === '/api/features') return { flags: { codeHarness: flag }, features: [] };
    if (rel === '/api/cli-providers') return { providers: [] };
    if (rel.startsWith('/api/machines')) return { machines: [], health: { machines: {} } };
    if (rel === '/api/code/harnesses') {
      if (counter) counter.n++;
      if (harnessStatus !== 200) return json({ error: 'synthetic' }, harnessStatus);
      return { harnesses };
    }
    return undefined;
  };
}

async function mountPane(d) {
  // Feature switches and the harness list are cached per module; each case starts from a fresh read.
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AccountsAiPane } = await d.ssr('/src/v2/shell/AccountsAiPane.tsx');
  await d.mount(d.React.createElement(AccountsAiPane, { targetSection: 'agent-providers' }));
  return d.waitFor(() => d.q('[data-agent-providers]'), { what: 'coding agents section' });
}

test('coding agents: each inventory state reads in plain words, with no invented account, plan or quota and no raw code', async () => {
  const counter = { n: 0 };
  await withDom(server, { role: 'member', handler: handlerFor({ counter }) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 5, { what: 'five harness rows' });
    const row = (id) => d.q(`[data-agent-provider="${id}"]`);
    const status = (id) => row(id).querySelector('[data-agent-provider-status]').textContent;

    assert.match(d.text(), /Coding agents/);
    assert.match(d.text(), /never sees or stores its tokens/);

    assert.equal(row('h-in').getAttribute('data-state'), 'ready');
    assert.equal(status('h-in'), 'Signed in');
    assert.match(row('h-in').textContent, /1\.2\.3/, 'version from the server');

    assert.equal(row('h-out').getAttribute('data-state'), 'attention');
    assert.equal(status('h-out'), 'Not signed in');
    assert.ok(row('h-out').querySelector('[data-status-dot="warning"]'), 'signed-out row is marked');
    assert.match(row('h-out').textContent, /Signs in with its own login · an API key/);
    assert.match(row('h-out').textContent, /runs in a terminal/, 'explains why sign-in is not offered here');

    assert.equal(row('h-local').getAttribute('data-state'), 'ready');
    assert.equal(status('h-local'), "Uses this server's models");
    assert.equal(row('h-local').querySelector('[data-status-dot]'), null);
    assert.equal(row('h-local').querySelector('[data-agent-provider-modes]'), null, 'a local-only harness does not repeat its status as a sign-in method');

    assert.equal(row('h-off').getAttribute('data-state'), 'off');
    assert.equal(status('h-off'), 'Unavailable');
    assert.match(row('h-off').querySelector('[data-agent-provider-reason]').textContent, /cannot be locked down/);

    assert.match(row('h-odd').textContent, /cannot be used on this server right now/, 'an unknown reason gets a generic sentence');
    assert.doesNotMatch(d.text(), /some_new_code|cannot_pin|weird_mode|cli_login|api_key/, 'no raw codes');
    assert.doesNotMatch(d.q('[data-agent-providers]').textContent, /quota|plan|subscription|token file|\.json/i, 'nothing the inventory does not report');

    assert.equal(d.requests.filter((r) => r.method && r.method !== 'GET').length, 0, 'read only: nothing is sent');

    // "Check again" re-reads the inventory along with the rest of the page.
    const before = counter.n;
    await d.click(d.byText('button', 'Check again'));
    await d.waitFor(() => counter.n > before, { what: 'harness inventory re-read' });
  });
});

test('coding agents: switched off, empty and failed inventories are honest, and a failure can be retried', async () => {
  await withDom(server, { handler: handlerFor({ flag: false }) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-agent-providers-missing]'), { what: 'missing note' });
    assert.equal(d.qa('[data-agent-provider]').length, 0, 'no fake list when the switch is off');
  });
  await withDom(server, { handler: handlerFor({ harnesses: [] }) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-agent-providers-empty]'), { what: 'empty note' });
  });
  const state = { status: 500 };
  const handler = (rel, method, body) => {
    if (rel === '/api/code/harnesses') return state.status === 200 ? { harnesses: HARNESSES.slice(0, 1) } : json({ error: 'synthetic' }, state.status);
    return handlerFor()(rel, method, body);
  };
  await withDom(server, { handler }, async (d) => {
    await mountPane(d);
    const alert = await d.waitFor(() => d.q('[data-agent-providers="error"] [role="alert"]'), { what: 'failed note' });
    assert.match(alert.textContent, /did not load/);
    state.status = 200;
    await d.click(alert.querySelector('button'));
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 1, { what: 'retry loads the list' });
  });
});

test('coding agents: written in the account language', async () => {
  await withDom(server, { language: 'de-DE', handler: handlerFor() }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 5, { what: 'rows' });
    await d.waitFor(() => /Coding-Agenten/.test(d.text()), { what: 'German section title' });
    assert.match(d.q('[data-agent-provider="h-off"]').textContent, /Nicht verfügbar/);
  });
});

// #4089: the Always / Ask / Never panel sits under the coding agents, wherever Code mode is on, and its choices are the ones the server stores.
const POLICY_DEFAULT = { read_workspace: 'always', edit_workspace: 'ask', shell: 'ask', network: 'ask', read_outside_workspace: 'always', mcp_tools: 'ask', os_actions: 'ask' };

function withPolicy(base, { policy = POLICY_DEFAULT, put } = {}) {
  return (rel, method, body) => {
    if (rel === '/api/code/policy' && method === 'PUT') return put ? put(body) : { policy: { ...POLICY_DEFAULT, ...body.policy } };
    if (rel === '/api/code/policy') return { policy };
    return base(rel, method, body);
  };
}

test('coding agents: "What agents may do" sits under the list, reads nothing until opened, and a choice is saved whole', async () => {
  await withDom(server, { role: 'member', handler: withPolicy(handlerFor()) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 5, { what: 'five harness rows' });
    const panel = await d.waitFor(() => d.q('[data-agent-policy] [data-harness-policy]'), { what: 'the permission panel' });
    assert.match(panel.textContent, /What agents may do/);
    assert.equal(d.requests.filter((r) => r.url === '/api/code/policy').length, 0, 'nothing is read until it is opened');
    await d.click(panel.querySelector('button'));
    await d.waitFor(() => d.qa('[data-policy-row]').length === 7, { what: 'seven rows' });
    const mode = (c, m) => d.q(`[data-policy-row="${c}"] [data-policy-mode="${m}"]`);
    // What the server says is what the panel shows: reading is Always until the person chooses otherwise.
    assert.equal(mode('read_workspace', 'always').getAttribute('aria-checked'), 'true');
    assert.equal(mode('edit_workspace', 'ask').getAttribute('aria-checked'), 'true');
    assert.equal(mode('edit_workspace', 'always').disabled, true, 'a write is never Always');
    await d.click(mode('network', 'never'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'PUT'), { what: 'the save' });
    const puts = d.requests.filter((r) => r.method === 'PUT');
    assert.equal(puts.length, 1);
    assert.equal(puts[0].url, '/api/code/policy');
    assert.deepEqual(puts[0].body, { policy: { ...POLICY_DEFAULT, network: 'never' } });
    await d.waitFor(() => d.q('[data-policy-note="saved"]'), { what: 'Saved' });
  });
});

test('coding agents: no permission panel when Code mode is off, and a server without the route says so', async () => {
  await withDom(server, { handler: withPolicy(handlerFor({ flag: false })) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.q('[data-agent-providers-missing]'), { what: 'missing note' });
    assert.equal(d.q('[data-agent-policy]'), null, 'the panel is not offered');
    assert.equal(d.requests.filter((r) => r.url === '/api/code/policy').length, 0);
  });
  await withDom(server, { handler: withPolicy(handlerFor(), { put: () => json({ error: 'not found' }, 404) }) }, async (d) => {
    await mountPane(d);
    await d.waitFor(() => d.qa('[data-agent-provider]').length === 5, { what: 'rows' });
    const panel = await d.waitFor(() => d.q('[data-agent-policy] [data-harness-policy]'), { what: 'panel' });
    await d.click(panel.querySelector('button'));
    await d.waitFor(() => d.qa('[data-policy-row]').length === 7, { what: 'rows' });
    await d.click(d.q('[data-policy-row="network"] [data-policy-mode="never"]'));
    await d.waitFor(() => d.q('[data-policy-note="failed"]'), { what: 'a refused save says so' });
    assert.equal(d.q('[data-policy-row="network"] [data-policy-mode="ask"]').getAttribute('aria-checked'), 'true', 'the old choice is back');
  });
});

test('settings search: "permissions" and "always ask never" lead to the page that holds the coding agents\' panel', async () => {
  await withDom(server, { handler: handlerFor() }, async (d) => {
    const m = await d.ssr('/src/v2/lib/settings-search.ts');
    for (const word of ['permissions', 'always ask never', 'coding agents']) {
      const hits = m.searchSettings(['General', 'Providers', 'Models'], word);
      assert.ok(hits.some((h) => h.id === 'Providers'), `"${word}" finds Providers`);
    }
  });
});
