'use strict';
// Settings > Providers & Models (S4b): the two-pane page. Every old control is reachable from a row, the on/off switches only ever
// call the S4a switch routes (never a sign-out, a delete or a key change), and a member sees no administrator request.
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => {
  const { createServer } = require('./vite-ssr-server.cjs');
  const fake = path.join(__dirname, 'fakes', 'xterm.js');
  server = await createServer({
    configFile: false, root: path.join(__dirname, '..', '..'), server: { middlewareMode: true }, appType: 'custom',
    plugins: [(await import('@vitejs/plugin-react')).default()],
    resolve: { alias: [
      { find: /^@xterm\/xterm\/css\/xterm\.css$/, replacement: path.join(__dirname, 'fakes', 'empty.css') },
      { find: /^@xterm\/xterm$/, replacement: fake },
      { find: /^@xterm\/addon-fit$/, replacement: fake },
    ] },
  });
});
test.after(async () => { await server.close(); });

const CLI = [
  { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_in', plan: 'Max', email: 'u…@example.com', checkedAt: null, canSignIn: true, enabled: true, loginId: null },
  { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'signed_out', plan: null, email: null, checkedAt: null, canSignIn: true, enabled: true, loginId: null },
  { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
  { cli: 'freebuff', title: 'Freebuff', via: 'terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
];

function makeHandler(calls, opts = {}) {
  const cli = CLI.map((p) => ({ ...p }));
  const off = new Set();
  const svc = [
    { id: 'p1', label: 'OpenAI', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…abcd', defaultModel: 'gpt-x', enabled: true },
    { id: 'p2', label: 'House service', baseUrl: 'http://machine-a:9000/v1', defaultModel: 'house-1', enabled: true },
  ];
  const machines = () => ({
    machines: [
      { id: 'local', builtIn: true, name: null, address: null, services: [] },
      { id: 'm-1', name: 'Garage box', address: 'machine-a:8080', services: ['chatFast'], ...(off.has('m-1') ? { enabled: false } : {}) },
    ],
    services: [],
    health: { services: {}, machines: { local: 'up', 'm-1': 'up' } },
  });
  return (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true, agents: true, codeHarness: true } };
    if (rel === '/api/cli-providers') return { providers: cli };
    const parsed = typeof body === 'string' ? JSON.parse(body || 'null') : body;
    const sw = /^\/api\/cli-providers\/(\w+)\/enabled$/.exec(rel);
    if (sw && method === 'PUT') {
      calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
      if (opts.failCli === sw[1]) return new Response('gateway', { status: 502 });
      const row = cli.find((p) => p.cli === sw[1]);
      row.enabled = parsed.enabled;
      return { cli: row.cli, enabled: row.enabled };
    }
    if (rel === '/api/providers/test' && method === 'POST') { calls.push(`${method} ${rel}`); return { ok: true }; }
    if (rel === '/api/providers' && method === 'POST') {
      calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
      const row = { id: `new${svc.length}`, label: parsed.label, baseUrl: parsed.baseUrl, defaultModel: parsed.defaultModel, enabled: true };
      svc.push(row);
      return row;
    }
    if (rel === '/api/providers') return { providers: [{ id: 'builtin-local', label: 'Local', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, isDefault: true }, ...svc.map((r) => ({ ...r }))] };
    const one = /^\/api\/providers\/(\w+)$/.exec(rel);
    if (one && method === 'PUT') { calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`); const row = svc.find((r) => r.id === one[1]); Object.assign(row, parsed); return { ...row }; }
    if (one && method === 'DELETE') { calls.push(`${method} ${rel}`); svc.splice(svc.findIndex((r) => r.id === one[1]), 1); return { ok: true }; }
    if (rel.startsWith('/api/models/machines')) {
      if (method === 'POST') {
        calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
        const b = parsed;
        if (b.action === 'enable') { if (b.enabled) off.delete(b.id); else off.add(b.id); }
      }
      return machines();
    }
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [{ id: 'h1', label: 'Coder', available: true, signedIn: true, localEndpoint: false, authModes: ['cli_login'], reason: null }] };
    return undefined;
  };
}

async function mount(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
  const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
  const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
  await d.settle(150);
}
const rowIds = (d) => d.qa('[data-pm-row]').map((r) => r.getAttribute('data-pm-row'));
const status = (d, id) => d.q(`[data-pm-row="${id}"] [data-pm-status]`)?.textContent.trim();

test('the list holds the local engine, each sign-in, each saved service, each added machine, the coding agents and Add provider', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowIds(d).includes('machine:m-1'), { what: 'every row' });
    assert.deepEqual(rowIds(d), ['local', 'cli:claude', 'cli:agy', 'cli:codex', 'cli:freebuff', 'api:p1', 'api:p2', 'machine:m-1', 'agents', 'add']);
    // Switches sit on the rows that can be switched; Freebuff, the local engine, the agents and Add provider have none.
    assert.deepEqual(d.qa('[data-pm-row] [data-pm-switch]').map((s) => s.getAttribute('data-pm-switch')), ['cli:claude', 'cli:agy', 'cli:codex', 'api:p1', 'api:p2', 'machine:m-1']);
    assert.ok(d.q('[data-pm-detail="cli:claude"] [data-cli-signout]'), 'the first signed-in account is open, with Sign out');
    assert.ok(d.q('[data-pm-detail="cli:claude"] [data-cli-change]'), 'and Change account');
    assert.equal(d.q('[data-add-service]') !== null, true, 'Add provider is the one entry to the add form');
  });
});

test('a switch calls only the switch route: the account stays signed in, nothing is signed out or deleted', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    const sw = await d.waitFor(() => d.q('[data-pm-row="cli:claude"] [data-pm-switch]'), { what: 'the Claude switch' });
    assert.equal(sw.getAttribute('aria-checked'), 'true');
    await d.click(sw);
    await d.waitFor(() => status(d, 'cli:claude') === 'Off', { what: `the row reads Off (calls ${JSON.stringify(calls)}, error ${d.q('[data-pm-error]')?.textContent}, status ${status(d, 'cli:claude')})` });
    assert.deepEqual(calls, ['PUT /api/cli-providers/claude/enabled {"enabled":false}']);
    assert.ok(!d.requests.some((r) => /logout|DELETE/.test(`${r.url} ${r.method}`)), 'no sign-out and no delete');
    assert.ok(d.q('[data-pm-detail="cli:claude"] [data-cli-signout]'), 'still offers Sign out, so still signed in');
    await d.click(d.q('[data-pm-row="machine:m-1"] [data-pm-switch]'));
    await d.waitFor(() => status(d, 'machine:m-1') === 'Off', { what: 'the machine row reads Off' });
    assert.equal(calls[1], 'POST /api/models/machines {"action":"enable","id":"m-1","enabled":false}');
    await d.click(d.q('[data-pm-row="machine:m-1"] button'));
    await d.waitFor(() => d.q('[data-pm-machine-off-note]'), { what: 'the line that says the roles are answered here' });
    await d.click(d.q('[data-pm-row="api:p1"] [data-pm-switch]'));
    await d.waitFor(() => /enabled":false/.test(calls[2] ?? ''), { what: 'the service switch' });
    assert.equal(calls[2], 'PUT /api/providers/p1 {"enabled":false}');
  });
});

test('picking a saved service shows its details with Edit and Remove', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.click(await d.waitFor(() => d.q('[data-pm-row="api:p1"] button'), { what: 'the service row' }));
    const detail = await d.waitFor(() => d.q('[data-api-provider-detail="p1"]'), { what: 'the details' });
    assert.match(detail.textContent, /api\.openai\.com/);
    assert.ok(detail.querySelector('[data-api-provider-edit]') && detail.querySelector('[data-api-provider-remove]'));
  });
});

const tile = (d, id) => d.q(`[data-wizard-tile="${id}"]`);
const step = (d) => d.q('[data-add-wizard]')?.getAttribute('data-wizard-step');
const button = (d, re) => d.qa('[data-add-wizard] button').find((b) => re.test(b.textContent.trim()));

test('Add provider is three steps: a two-column grid of providers, then a name, then how to set it up', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.waitFor(() => d.q('[data-add-wizard]'), { what: 'the steps' });
    assert.equal(step(d), '1');
    assert.deepEqual(d.qa('[data-wizard-tile]').map((b) => b.getAttribute('data-wizard-tile')), ['cli:claude', 'cli:codex', 'cli:agy', 'openrouter', 'ollama', 'lmstudio', 'lemonade', 'nvidia', 'custom']);
    assert.match(d.q('ul[aria-label="Providers you can add"]').className, /grid-cols-2/);
    await d.click(tile(d, 'ollama'));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    assert.equal(d.q('[data-add-wizard] input').value, 'Ollama');
    await d.click(button(d, /^Back$/));
    await d.waitFor(() => step(d) === '1', { what: 'back to the grid' });
    await d.click(d.q('[data-add-wizard] [data-wizard-tile="custom"]'));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    assert.equal(button(d, /^Continue$/).disabled, true, 'a service needs a name before it can go on');
  });
});

test('a service set up by hand is tested, saved with the same two requests as before, and then shown in the list', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'ollama'), { what: 'the Ollama tile' }));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    assert.equal(d.q('[data-wizard-signin]'), null, 'a plain service has no sign-in');
    const url = d.qa('[data-add-wizard] input').find((i) => /11434/.test(i.value));
    assert.ok(url, 'the address is filled in from the preset');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-pm-row="api:new2"]'), { what: 'the new service in the list' });
    assert.equal(calls[0].startsWith('POST /api/providers/test'), true);
    assert.equal(calls[1].startsWith('POST /api/providers {'), true);
    assert.match(calls[1], /"label":"Ollama"/);
    assert.deepEqual(rowIds(d).filter((r) => r.startsWith('api:')), ['api:p1', 'api:p2', 'api:new2']);
  });
});

test('a sign-in provider offers Sign in (the existing flow) first and Configure manually second', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'cli:agy'), { what: 'the Gemini tile' }));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    assert.equal(d.q('[data-add-wizard] input').value, 'Gemini (API key)');
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    assert.match(d.q('[data-wizard-signin]').textContent, /Sign in to Gemini/);
    assert.ok(button(d, /^Configure manually$/), 'manual setup is the other way');
    assert.equal(d.qa('[data-add-wizard] input').some((i) => /generativelanguage/.test(i.value)), false, 'no fields until asked');
    await d.click(button(d, /^Configure manually$/));
    await d.waitFor(() => d.qa('[data-add-wizard] input').some((i) => /generativelanguage\.googleapis\.com/.test(i.value)), { what: 'the address of the key flow' });
    assert.ok(d.q('[data-wizard-signin]'), 'sign-in stays available');
    await d.click(d.q('[data-wizard-signin]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'POST' && r.url === '/api/cli-providers/agy/login'), { what: 'the official sign-in starting' });
    assert.deepEqual(calls, [], 'nothing was saved by choosing to sign in');
  });
});

test('a provider that is already signed in opens its account page instead of starting a second sign-in', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'cli:claude'), { what: 'the Claude tile' }));
    await d.click(await d.waitFor(() => button(d, /^Continue$/), { what: 'continue' }));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    assert.match(d.q('[data-wizard-signin]').textContent, /Open Claude/);
    await d.click(d.q('[data-wizard-signin]'));
    await d.waitFor(() => d.q('[data-pm-detail="cli:claude"]'), { what: 'the account page' });
    assert.equal(d.requests.some((r) => /\/login$/.test(r.url)), false);
  });
});

test('a member sees their own sign-ins and services but no machines and sends no administrator request', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowIds(d).includes('cli:claude'), { what: 'the sign-ins' });
    assert.ok(!rowIds(d).some((r) => r.startsWith('machine:')));
    assert.ok(!d.qa('[data-pm-row] [data-pm-switch]').some((s) => /^machine:/.test(s.getAttribute('data-pm-switch'))), 'no machine switches');
    assert.ok(d.q('[data-pm-row="api:p1"] [data-pm-switch]'), 'their own service can be switched');
    assert.deepEqual(d.requests.filter((r) => /^\/api\/(admin\/|models\/machines)/.test(r.url)), []);
  });
});

const rowPressed = (d, id) => d.q(`[data-pm-row="${id}"] button`)?.getAttribute('aria-pressed');
const harnessCalls = (d) => d.requests.filter((r) => r.url.startsWith('/api/code/harnesses')).length;

test('a switch that fails on a row that is not open says so in a banner that stays until that row is switched again', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls, { failCli: 'agy' }) }, async (d) => {
    await mount(d);
    await d.click(await d.waitFor(() => d.q('[data-pm-row="cli:agy"] [data-pm-switch]'), { what: 'the Gemini switch' }));
    const alert = await d.waitFor(() => d.q('[data-pm-error][role="alert"]'), { what: 'the banner' });
    assert.match(alert.textContent, /Gemini/);
    assert.equal(rowPressed(d, 'cli:claude'), 'true', 'the failing row is not the open one');
    await d.click(d.q('[data-pm-row="local"] button'));
    await d.settle(100);
    assert.ok(d.q('[data-pm-error]'), 'picking another row does not wipe it');
    assert.equal(d.q('[data-pm-row="cli:agy"] [data-pm-switch]').getAttribute('aria-checked'), 'true', 'the failed switch did not change the row');
  });
});

test('the Local engine page has no second way to add providers, and a machines request that fails is said out loud', async () => {
  const handler = makeHandler([]);
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: (rel, method, body) => (rel.startsWith('/api/models/machines') ? new Response('gateway', { status: 502 }) : handler(rel, method, body)) }, async (d) => {
    await mount(d);
    await d.click(await d.waitFor(() => d.q('[data-pm-row="local"] button'), { what: 'the Local engine row' }));
    await d.waitFor(() => d.q('[data-pm-load-failed]'), { what: 'the load-failed line' });
    assert.ok(!/Add or change providers/.test(d.q('[data-providers-models]').textContent), 'the Add provider row is the one way in');
  });
});

test('a service can be changed and removed, a new one is listed at once, and the open service does not leak into the next', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await d.click(await d.waitFor(() => d.q('[data-pm-row="api:p1"] button'), { what: 'the first service' }));
    await d.click(await d.waitFor(() => d.q('[data-api-provider-edit]'), { what: 'Edit' }));
    const form = await d.waitFor(() => d.q('[data-api-provider-detail="p1"] form'), { what: 'the edit form' });
    await d.click(d.q('[data-pm-row="api:p2"] button'));
    await d.waitFor(() => d.q('[data-api-provider-detail="p2"]'), { what: 'the second service' });
    assert.equal(d.q('[data-api-provider-detail="p2"] form'), null, 'edit mode did not follow the selection');
    assert.equal(form.isConnected, false);
    await d.click(d.q('[data-api-provider-edit]'));
    const name = await d.waitFor(() => d.q('[data-api-provider-detail="p2"] form input'), { what: 'the name box' });
    await d.setValue(name, 'House service 2');
    await d.click(d.qa('[data-api-provider-detail="p2"] form button').find((b) => /Save changes/.test(b.textContent)));
    await d.waitFor(() => calls.some((c) => c.startsWith('PUT /api/providers/p2 ')), { what: 'the save' });
    assert.match(calls.find((c) => c.startsWith('PUT /api/providers/p2 ')), /"label":"House service 2"/);
    await d.click(await d.waitFor(() => d.q('[data-api-provider-remove]'), { what: 'Remove' }));
    await d.click(await d.waitFor(() => d.qa('[role="alertdialog"] button').find((b) => /^Remove$/.test(b.textContent.trim())), { what: 'the confirmation' }));
    await d.waitFor(() => calls.includes('DELETE /api/providers/p2'), { what: 'the removal' });
    await d.waitFor(() => !rowIds(d).includes('api:p2'), { what: 'the row gone' });
    // Add: the new service is in the list and open the moment it is saved.
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'custom'), { what: 'the Another service tile' }));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    await d.setValue(d.q('[data-add-wizard] input'), 'Brand new');
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    await d.setValue(d.q('[data-add-wizard] form input'), 'http://machine-a:7000/v1');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-pm-row="api:new1"]'), { what: 'the new row' });
    assert.equal(rowPressed(d, 'api:new1'), 'true');
  });
});

test('Check again reads the coding agents again too', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => harnessCalls(d) > 0, { what: 'the first read of the coding agents' });
    const before = harnessCalls(d);
    await d.click(d.qa('[data-providers-models] button').find((b) => /Check again/.test(b.textContent)));
    await d.waitFor(() => harnessCalls(d) > before, { what: 'a second read' });
  });
});

test('Change account opens the sign-in sheet for that account, and the "used next" line goes while the account is off', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => d.q('[data-pm-detail="cli:claude"] [data-cli-change]'), { what: 'Change account' });
    assert.ok(d.q('[data-pm-detail="cli:claude"] [data-cli-use-next]'), 'the line is there while it is on');
    await d.click(d.q('[data-pm-row="cli:claude"] [data-pm-switch]'));
    await d.waitFor(() => !d.q('[data-pm-detail="cli:claude"] [data-cli-use-next]'), { what: 'the line gone while the account is off' });
    await d.click(d.q('[data-pm-detail="cli:claude"] [data-cli-change]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'POST' && r.url === '/api/cli-providers/claude/login'), { what: 'the sign-in starting' });
  });
});

test('the old section links land on the matching row: the coding agents, or the first saved service', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/agent-providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowPressed(d, 'agents') === 'true', { what: 'the coding agents row open' });
  });
  await withDom(server, { role: 'admin', hash: '#/settings/api-providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowPressed(d, 'api:p1') === 'true', { what: 'the first saved service open' });
  });
});

test('every list item on the page sits in a list (valid markup for screen readers)', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowIds(d).includes('machine:m-1'), { what: 'every row' });
    const orphans = d.qa('[data-providers-models] [role="listitem"]').filter((li) => !li.parentElement?.closest('[role="list"]') || li.parentElement.getAttribute('role') === 'group');
    assert.deepEqual(orphans.map((li) => li.getAttribute('data-pm-row') ?? li.getAttribute('data-cli-row')), []);
    for (const li of d.qa('[data-providers-models] [role="listitem"]')) {
      const parent = li.parentElement;
      assert.ok(parent.getAttribute('role') === 'list' || parent.closest('[role="list"]'), 'a list item has a list around it');
    }
  });
});

test('a deep link to the services waits for the list to load, even when it loads late', async () => {
  const base = makeHandler([]);
  await withDom(server, { role: 'admin', hash: '#/settings/api-providers', handler: async (rel, method, body) => {
    if (rel === '/api/providers' && method === 'GET') await new Promise((r) => setTimeout(r, 2500));
    return base(rel, method, body);
  } }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowPressed(d, 'api:p1') === 'true', { what: 'the first saved service open after a slow load' });
  });
});

test('the cursor follows the steps: the name box, the sign-in button, and back to the tile you picked', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'cli:agy'), { what: 'the Gemini tile' }));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    await d.waitFor(() => d.q('[data-add-wizard] input') === d.w.document.activeElement, { what: 'the cursor in the name box' });
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => d.q('[data-wizard-signin]') === d.w.document.activeElement, { what: 'the cursor on Sign in' });
    await d.click(button(d, /^Back$/));
    await d.click(button(d, /^Back$/));
    await d.waitFor(() => step(d) === '1' && tile(d, 'cli:agy') === d.w.document.activeElement, { what: 'the cursor back on the Gemini tile' });
  });
});
