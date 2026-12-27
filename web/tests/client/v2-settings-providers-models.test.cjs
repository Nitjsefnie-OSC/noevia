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

const refuse = (status, error) => new Response(JSON.stringify({ error }), { status, headers: { 'content-type': 'application/json' } });
// provider_probe.rs: a typed address is tested only when it is loopback, private or a registered machine's; a saved row's own address is always tested.
const isPublic = (u) => { try { const h = new URL(u).hostname; return !(h === 'localhost' || /^(127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(h) || h.startsWith('machine-')); } catch { return true; } };
const NOT_ALLOWED = 'This address cannot be checked from the server: only loopback, private network and registered machine addresses, or a saved provider\u2019s own address.';
const NOT_APPROVED = 'Provider origin is not approved for member connections; contact an administrator.';

function makeHandler(calls, opts = {}) {
  const cli = CLI.map((p) => ({ ...p, ...(opts.cli?.[p.cli] ?? {}) }));
  const admin = (opts.role ?? 'admin') === 'admin';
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
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: opts.signIns !== false, agents: true, codeHarness: true } };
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
    if (rel === '/api/providers/test' && method === 'POST') {
      calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
      // The server's order: no row, no member (403); the member's origin must be approved (400); a typed public address is never tested (400).
      const saved = parsed.providerId ? svc.find((r) => r.id === parsed.providerId) : null;
      const owned = !!saved && new URL(saved.baseUrl).origin === new URL(parsed.baseUrl).origin;
      if (!admin && !owned) return refuse(403, 'administrator required');
      if (!owned && isPublic(parsed.baseUrl)) return refuse(400, NOT_ALLOWED);
      if (/unreachable/.test(parsed.baseUrl)) return refuse(502, 'fetch failed');
      return { ok: true, models: [] };
    }
    if (rel === '/api/providers' && method === 'POST') {
      calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
      if (parsed.shared && !admin) return refuse(403, 'administrator required for shared providers');
      if (!admin && !(opts.approved ?? []).includes(new URL(parsed.baseUrl).origin)) return refuse(400, NOT_APPROVED);
      const row = { id: `new${svc.length}`, label: parsed.label, baseUrl: parsed.baseUrl, defaultModel: parsed.defaultModel, enabled: true, shared: !!parsed.shared };
      svc.push(row);
      return row;
    }
    if (rel === '/api/providers') return { providers: [{ id: 'builtin-local', label: 'Local', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, isDefault: true }, ...svc.map((r) => ({ ...r }))] };
    const one = /^\/api\/providers\/(\w+)$/.exec(rel);
    if (one && method === 'PUT') { calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`); const row = svc.find((r) => r.id === one[1]); Object.assign(row, parsed); return { ...row }; }
    if (one && method === 'DELETE') { calls.push(`${method} ${rel}`); if (opts.failDelete) return new Response('gateway', { status: 502 }); svc.splice(svc.findIndex((r) => r.id === one[1]), 1); return { ok: true }; }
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
    // Switches sit on the rows that can be switched; an account before its sign-in, Freebuff, the local engine, the agents and Add provider have none.
    assert.deepEqual(d.qa('[data-pm-row] [data-pm-switch]').map((s) => s.getAttribute('data-pm-switch')), ['cli:claude', 'api:p1', 'api:p2', 'machine:m-1']);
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

test('a service set up by hand is saved, then tested by its own id, and then shown in the list', async () => {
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
    assert.equal(calls[0].startsWith('POST /api/providers {'), true, 'kept first');
    assert.match(calls[0], /"label":"Ollama"/);
    assert.match(calls[1], /^POST \/api\/providers\/test .*"providerId":"new2"/, 'then tested by the new row');
    assert.equal(calls.length, 2);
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
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls, { failCli: 'agy', cli: { agy: { state: 'signed_in' } } }) }, async (d) => {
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

test('Change account opens the sign-in sheet for that account, and the line about what it gives goes while the account is off', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => d.q('[data-pm-detail="cli:claude"] [data-cli-change]'), { what: 'Change account' });
    assert.ok(d.q('[data-pm-detail="cli:claude"] [data-cli-gives]'), 'the line is there while it is on');
    await d.click(d.q('[data-pm-row="cli:claude"] [data-pm-switch]'));
    await d.waitFor(() => !d.q('[data-pm-detail="cli:claude"] [data-cli-gives]'), { what: 'the line gone while the account is off' });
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


// ---- S5 r2: against the real server's rules --------------------------------------------------------------------------------------------

async function toConfig(d, tileId, name) {
  await d.click(d.q('[data-add-service]'));
  await d.click(await d.waitFor(() => tile(d, tileId), { what: `the ${tileId} tile` }));
  await d.waitFor(() => step(d) === '2', { what: 'the name step' });
  if (name) await d.setValue(d.q('[data-add-wizard] input'), name);
  await d.click(button(d, /^Continue$/));
  await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
}
const field = (d, re) => d.qa('[data-add-wizard] label').find((l) => re.test(l.textContent))?.querySelector('input');
const keyBox = (d) => d.q('[data-add-wizard] input[name="provider-key"]');
const pressEscape = (d, el) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });

test('a public key service (OpenRouter) saves for an administrator: kept first, tested by its id, listed (the real server refuses a typed public address)', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await toConfig(d, 'openrouter');
    await d.setValue(keyBox(d), 'sk-or-secret');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-pm-row="api:new2"]'), { what: `the new service in the list (calls ${JSON.stringify(calls)}, error ${d.q('[data-add-wizard] [role="alert"]')?.textContent})` });
    assert.equal(calls.length, 2);
    assert.match(calls[0], /^POST \/api\/providers \{.*"baseUrl":"https:\/\/openrouter\.ai/);
    assert.match(calls[1], /^POST \/api\/providers\/test .*"providerId":"new2"/);
    assert.ok(!d.requests.some((r) => r.method === 'DELETE'), 'a service that answers is kept');
  });
});

test('a service that does not answer is taken out of the list again; the error shows, Connect works again and the key is still typed', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await toConfig(d, 'custom', 'Dead end');
    await d.setValue(field(d, /Web address/), 'https://unreachable.example/v1');
    await d.setValue(keyBox(d), 'sk-keep-me');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-add-wizard] [role="alert"]'), { what: 'the error' });
    assert.match(calls.join('\n'), /POST \/api\/providers \{[\s\S]*POST \/api\/providers\/test [\s\S]*"providerId":"new2"/);
    assert.ok(d.requests.some((r) => r.method === 'DELETE' && r.url === '/api/providers/new2'), 'the saved row is removed again');
    assert.equal(rowIds(d).includes('api:new2'), false, 'and it is not listed');
    assert.equal(button(d, /^Connect this service$/).disabled, false, 'Connect works again');
    assert.equal(button(d, /^Connect this service$/).hasAttribute('aria-disabled'), false);
    assert.equal(keyBox(d).value, 'sk-keep-me', 'the key stays so it can be tried again');
  });
});

test('a failed test whose removal also fails says the service was saved, and the list reloads so it shows (no silent orphan, no duplicate on retry)', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls, { failDelete: true }) }, async (d) => {
    await mount(d);
    await toConfig(d, 'custom', 'Dead end');
    await d.setValue(field(d, /Web address/), 'https://unreachable.example/v1');
    await d.setValue(keyBox(d), 'sk-keep-me');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-add-wizard] [role="alert"]'), { what: 'the error' });
    assert.match(d.q('[data-add-wizard] [role="alert"]').textContent, /It was saved, but the test failed and it could not be taken out again\. Remove it from the list/);
    await d.waitFor(() => rowIds(d).includes('api:new2'), { what: 'the saved row shows in the list, to remove by hand' });
    assert.equal(calls.filter((c) => c === 'POST /api/providers' || c.startsWith('POST /api/providers {')).length, 1, 'saved once');
    assert.equal(keyBox(d).value, 'sk-keep-me', 'the key stays so nothing has to be typed again');
  });
});

test('Escape after a refused Connect goes back a step and leaves Settings open', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: makeHandler([], { role: 'member', approved: [] }) }, async (d) => {
    await mount(d);
    await toConfig(d, 'openrouter');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-add-wizard] [role="alert"]'), { what: 'the refusal' });
    assert.equal(button(d, /^Connect this service$/).disabled, false, 'Connect works again, so the cursor is not dropped to the page');
    await pressEscape(d, d.q('[data-add-wizard] input'));
    await d.waitFor(() => step(d) === '2', { what: 'Escape went back a step' });
    assert.ok(d.q('[data-providers-models]'), 'the page is still there');
    assert.equal(d.q('[data-add-wizard] [role="alert"]'), null, 'and the refusal is cleared');
  });
});

test('a member adding an address the administrator has not approved is told so, and nothing is tested or left behind', async () => {
  const calls = [];
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: makeHandler(calls, { role: 'member', approved: [] }) }, async (d) => {
    await mount(d);
    await toConfig(d, 'openrouter');
    assert.equal(d.q('[data-add-wizard] input[type="checkbox"]'), null, 'no Share box for a member');
    assert.match(d.q('[data-add-wizard]').textContent, /administrator may need to approve/i, 'said up front');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-add-wizard] [role="alert"]'), { what: 'the refusal' });
    assert.match(d.q('[data-add-wizard] [role="alert"]').textContent, /not approved for member connections/);
    assert.equal(calls.length, 1);
    assert.match(calls[0], /^POST \/api\/providers \{/);
    assert.doesNotMatch(calls[0], /"shared":true/);
    assert.ok(!d.requests.some((r) => r.method === 'DELETE'), 'nothing was saved, so nothing is deleted');
  });
});

test('a member adding an approved address saves it for themselves (shared:false) and it is tested by id', async () => {
  const calls = [];
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: makeHandler(calls, { role: 'member', approved: ['https://openrouter.ai'] }) }, async (d) => {
    await mount(d);
    await toConfig(d, 'openrouter');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-pm-row="api:new2"]'), { what: 'the new service in the list' });
    assert.match(calls[0], /"shared":false/);
    assert.match(calls[1], /"providerId":"new2"/);
  });
});

test('an administrator can share a new service with everyone: the box is on step 2, and shared is sent only when it is ticked', async () => {
  for (const tick of [false, true]) {
    const calls = [];
    await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
      await mount(d);
      await d.click(d.q('[data-add-service]'));
      await d.click(await d.waitFor(() => tile(d, 'ollama'), { what: 'the Ollama tile' }));
      await d.waitFor(() => step(d) === '2', { what: 'the name step' });
      const box = d.q('[data-add-wizard] input[type="checkbox"]');
      assert.ok(box, 'the admin sees the Share box');
      assert.ok(box.closest('label').className.includes('min-h-touch'), 'a row of at least 44px');
      if (tick) await d.click(box);
      await d.click(button(d, /^Continue$/));
      await d.click(await d.waitFor(() => button(d, /^Connect this service$/), { what: 'Connect' }));
      await d.waitFor(() => d.q('[data-pm-row="api:new2"]'), { what: 'the new service' });
      assert.match(calls[0], tick ? /"shared":true/ : /"shared":false/);
    });
  }
});

test('nothing typed for one service follows the person to the next one: key, model, context length and Share are cleared when the tile changes', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await toConfig(d, 'openrouter');
    await d.setValue(keyBox(d), 'sk-or-secret');
    await d.setValue(field(d, /Model to use/), 'some/model');
    await d.setValue(field(d, /Context length/), '32000');
    await d.click(button(d, /^Back$/));
    await d.click(d.q('[data-add-wizard] input[type="checkbox"]'));
    await d.click(button(d, /^Back$/));
    await d.waitFor(() => step(d) === '1', { what: 'the grid' });
    await d.click(tile(d, 'ollama'));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    assert.equal(d.q('[data-add-wizard] input[type="checkbox"]').checked, false, 'Share is off again');
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    assert.equal(keyBox(d).value, '');
    assert.equal(field(d, /Model to use/).value, '');
    assert.equal(field(d, /Context length/).value, '');
    assert.match(field(d, /Web address/).value, /11434/);
  });
});

test('with sign-ins off, Claude, ChatGPT and Gemini are key-only: no Sign in button, and the page says why', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([], { signIns: false }) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.waitFor(() => tile(d, 'cli:claude'), { what: 'the Claude tile' });
    assert.doesNotMatch(tile(d, 'cli:claude').textContent, /Sign in/, 'its line no longer promises a sign-in');
    await d.click(tile(d, 'cli:claude'));
    await d.waitFor(() => step(d) === '2', { what: 'the name step' });
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'the setup step' });
    assert.equal(d.q('[data-wizard-signin]'), null);
    assert.match(d.q('[data-add-wizard]').textContent, /not turned on here/);
    assert.ok(field(d, /Web address/), 'the key form is already open');
    assert.match(field(d, /Web address/).value, /api\.anthropic\.com/);
  });
});

test('a sign-in whose program is not installed says so and goes straight to the key form', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await toConfig(d, 'cli:codex');
    assert.equal(d.q('[data-wizard-signin]'), null, 'no Sign in that would lead nowhere');
    assert.match(d.q('[data-add-wizard]').textContent, /not installed/);
    assert.ok(field(d, /Web address/), 'the key form is open');
  });
});

test('Cancel is on every step, Enter on step 2 goes on, and Escape goes back a step (and out from the first) without closing Settings', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    for (const stopAt of [1, 2, 3]) {
      await d.click(d.q('[data-add-service]'));
      await d.waitFor(() => step(d) === '1', { what: 'step 1' });
      if (stopAt > 1) { await d.click(tile(d, 'ollama')); await d.waitFor(() => step(d) === '2', { what: 'step 2' }); }
      if (stopAt > 2) { await d.click(button(d, /^Continue$/)); await d.waitFor(() => step(d) === '3', { what: 'step 3' }); }
      assert.ok(button(d, /^Cancel$/), `Cancel on step ${stopAt}`);
      await d.click(button(d, /^Cancel$/));
      await d.waitFor(() => !d.q('[data-add-wizard]'), { what: `the steps closed from step ${stopAt}` });
    }
    // Enter on step 2 is Continue.
    await d.click(d.q('[data-add-service]'));
    await d.click(await d.waitFor(() => tile(d, 'ollama'), { what: 'the tile' }));
    await d.waitFor(() => step(d) === '2', { what: 'step 2' });
    await d.act(async () => { d.q('[data-add-wizard] form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
    await d.waitFor(() => step(d) === '3', { what: 'Enter went on' });
    // Escape: 3 -> 2 -> 1 -> closed.
    await pressEscape(d, d.q('[data-add-wizard] input'));
    await d.waitFor(() => step(d) === '2', { what: 'Escape went back to step 2' });
    await pressEscape(d, d.q('[data-add-wizard] input'));
    await d.waitFor(() => step(d) === '1', { what: 'Escape went back to the grid' });
    await pressEscape(d, tile(d, 'ollama'));
    await d.waitFor(() => !d.q('[data-add-wizard]'), { what: 'Escape from the grid closed the steps' });
    assert.ok(d.q('[data-providers-models]'), 'the page is still there');
  });
});

test('the cursor starts on the first tile, a tile is a plain button (it goes somewhere, so it is not a toggle), and Connect cannot be sent twice', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await d.click(d.q('[data-add-service]'));
    await d.waitFor(() => d.q('[data-add-wizard] [data-wizard-tile]') === d.w.document.activeElement, { what: 'the cursor on the first tile' });
    assert.equal(tile(d, 'ollama').hasAttribute('aria-pressed'), false);
    await d.click(tile(d, 'ollama'));
    await d.waitFor(() => step(d) === '2', { what: 'step 2' });
    await d.click(button(d, /^Continue$/));
    await d.waitFor(() => step(d) === '3', { what: 'step 3' });
    const form = d.q('[data-add-wizard] form[aria-label="Configure manually"]');
    await d.act(async () => {
      form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true }));
      form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true }));
    });
    await d.waitFor(() => d.q('[data-pm-row="api:new2"]'), { what: 'the service' });
    assert.equal(calls.filter((c) => c.startsWith('POST /api/providers {')).length, 1, 'one service, not two');
  });
});

test('an address that is not http(s) is refused before anything is sent', async () => {
  const calls = [];
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler(calls) }, async (d) => {
    await mount(d);
    await toConfig(d, 'custom', 'Files');
    await d.setValue(field(d, /Web address/), 'ftp://files.example/v1');
    await d.click(button(d, /^Connect this service$/));
    await d.waitFor(() => d.q('[data-add-wizard] [role="alert"]'), { what: 'the refusal' });
    assert.match(d.q('[data-add-wizard] [role="alert"]').textContent, /http:\/\/ or https:\/\//);
    assert.deepEqual(calls, []);
  });
});

// ── Plan usage (GET /api/admin/quota-hub) ──
const HOUR = 3600e3;
const hub = (now = Date.now()) => {
  const at = (h) => new Date(now + h * HOUR).toISOString();
  return { available: true, checked_at: now, thresholds: { soft: 0.78, stop: 0.97 }, providers: [
    { provider: 'claude', meters: [
      { window_minutes: 10080, scope: null, state: 'OK', used_pct: 99.72, resets_at: at(50), age_s: 600 },
      { window_minutes: 300, scope: null, state: 'OK', used_pct: 12.4, resets_at: at(2), age_s: 60 },
      { window_minutes: 10080, scope: 'scope:a', state: 'OK', used_pct: 0, resets_at: at(50), age_s: 60 },
      { window_minutes: 10080, scope: 'scope:b', state: 'OK', used_pct: 61, resets_at: at(20), age_s: 60 },
      { window_minutes: 10080, scope: 'scope:c', state: 'OK', used_pct: 40, resets_at: at(20), age_s: 60 },
    ] },
    { provider: 'codex', meters: [{ window_minutes: 300, scope: null, state: 'UNKNOWN', used_pct: null, resets_at: at(2), age_s: 9000 }, { window_minutes: 10080, scope: null, state: 'OK', used_pct: 70, resets_at: at(-1), age_s: 9000 }] },
    { provider: 'colab_gpu', meters: [{ window_minutes: 43200, scope: null, state: 'OK', used_pct: 5, resets_at: at(90), age_s: 1 }] },
    { provider: 'constructor', meters: [{ window_minutes: 300, scope: null, state: 'OK', used_pct: 5, resets_at: at(1), age_s: 1 }] },
  ] };
};

test('plan usage: only a good number is a number, and nothing is guessed around an unknown one', async () => {
  const { parsePlanUsage, planAt, nextReset, windowLength } = await server.ssrLoadModule('/src/v2/lib/plan-usage.ts');
  const now = Date.now();
  const read = parsePlanUsage(hub(now));
  assert.deepEqual(Object.keys(read.meters).sort(), ['claude', 'codex'], 'plans that are not a sign-in here are left out');
  const claude = planAt(read, 'claude', now);
  assert.deepEqual(claude.windows.map((w) => [w.minutes, w.some, w.used, w.atLeast]), [[300, false, 12.4, false], [10080, false, 99.72, false], [10080, true, 61, false]]);
  assert.equal(claude.readAt, now - 600e3, 'the oldest number says when it was measured');
  assert.equal(nextReset(read, now), now + 2 * HOUR);
  // Three hours later the 5-hour window has ended: its number is gone, the others stay.
  assert.deepEqual(planAt(read, 'claude', now + 3 * HOUR).windows.map((w) => [w.used, w.resetsAt === null]), [[null, true], [99.72, false], [61, false]]);
  const codex = planAt(read, 'codex', now);
  assert.deepEqual(codex.windows.map((w) => [w.minutes, w.used]), [[300, null], [10080, null]]);
  assert.equal(codex.windows[1].resetsAt, null, 'an ended window has no start to wait for');
  assert.equal(codex.readAt, null);

  const at = new Date(now + HOUR).toISOString();
  const of = (...meters) => planAt(parsePlanUsage({ available: true, checked_at: now, providers: [{ provider: 'claude', meters: meters.map((m) => ({ window_minutes: 300, scope: null, state: 'OK', used_pct: 40, resets_at: at, age_s: 60, ...m })) }] }), 'claude', now);
  const one = (m) => of(m).windows[0].used;
  assert.equal(one({}), 40);
  for (const bad of [{ used_pct: -1 }, { used_pct: 250 }, { used_pct: '12' }, { used_pct: null }, { state: 'STALE' }, { state: undefined }]) assert.equal(one(bad), null, JSON.stringify(bad));
  assert.deepEqual([one({ used_pct: 0 }), one({ used_pct: 100 })], [0, 100]);
  assert.equal(of({ used_pct: 0 }).windows[0].resetsAt, null, 'a window nobody has used has no end yet');
  for (const minutes of [0, -5, 1.5, 1e300, null]) assert.equal(of({ window_minutes: minutes }), null, `a window of ${minutes} minutes is no window`);
  const said = (...m) => of(...m).windows.map((w) => [w.some, w.used, w.atLeast]);
  assert.deepEqual(said({ used_pct: 12 }, { used_pct: null }), [[false, 12, true]], 'one of two unknown: at least');
  assert.deepEqual(said({ used_pct: 0 }, { used_pct: null }), [[false, null, false]], 'at least nothing is not known');
  assert.deepEqual(said({}, { scope: 'a', used_pct: 0 }), [[false, 40, false]], 'an unused limit on some models is no news');
  assert.deepEqual(said({}, { scope: 'a', used_pct: null }), [[false, 40, false], [true, null, false]], 'one that cannot be read is said');
  assert.equal(of({ age_s: null }).readAt, null);
  assert.equal(of({}, { window_minutes: 600, age_s: null }).readAt, null, 'an unknown age is not passed over');
  assert.equal(of({ age_s: 1e300 }).readAt, null);

  for (const bad of [null, [], {}, { available: false, error: 'unreachable' }, { available: 'yes' }]) assert.deepEqual(parsePlanUsage(bad), { ok: false });
  const empty = parsePlanUsage({ available: true, providers: [null, 7, { provider: 'claude', meters: 'x' }] });
  assert.deepEqual([empty.soft, planAt(empty, 'claude', now), nextReset(empty, now)], [80, null, null]);
  assert.deepEqual([windowLength(300, 'en-GB'), windowLength(10080, 'en-GB'), windowLength(10080, 'de-DE')], ['5 hours', '7 days', '7 Tage']);
});

const withHub = (answer, opts) => { const inner = makeHandler([], opts); return (rel, method, body) => (rel === '/api/admin/quota-hub' ? answer() : inner(rel, method, body)); };

test('a sign-in shows how much of its plan is used; Freebuff, which the hub does not know, shows nothing', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: withHub(hub, { cli: { agy: { state: 'signed_in' }, codex: { state: 'signed_in', installed: true } } }) }, async (d) => {
    await mount(d);
    const card = await d.waitFor(() => d.q('[data-pm-detail="cli:claude"] [data-plan-usage="claude"]'), { what: 'the usage card' });
    const text = card.textContent;
    for (const part of ['5 hours', '12% used', '7 days', '99% used', '7 days, some models', '61% used', 'Measured']) assert.ok(text.includes(part), `${part} in ${text}`);
    assert.ok(!text.includes('100%'), 'a plan with a little left never reads as used up');
    assert.deepEqual([...card.querySelectorAll('[role="progressbar"]')].map((b) => [b.getAttribute('aria-label'), b.getAttribute('aria-valuenow')]), [['5 hours', '12'], ['7 days', '99'], ['7 days, some models', '61']]);
    await d.click(d.q('[data-pm-row="cli:codex"] button'));
    const codex = await d.waitFor(() => d.q('[data-plan-usage="codex"]'), { what: 'the ChatGPT card' });
    assert.equal(codex.querySelectorAll('[data-plan-usage-unknown]').length, 2);
    assert.equal(codex.querySelectorAll('[role="progressbar"]').length, 0, 'no bar for a number nobody knows');
    await d.click(d.q('[data-pm-row="cli:agy"] button'));
    assert.ok(await d.waitFor(() => d.q('[data-plan-usage="agy"] [data-plan-usage-none]'), { what: 'a plan without numbers says so' }));
    await d.click(d.q('[data-pm-row="cli:freebuff"] button'));
    await d.waitFor(() => d.q('[data-pm-detail="cli:freebuff"]'), { what: 'Freebuff' });
    assert.equal(d.qa('[data-plan-usage]').length, 0);
  });
});

test('no hub on the server: no usage card; a hub that cannot be read says so; a member never asks', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: withHub(() => refuse(404, 'The quota hub is not configured')) }, async (d) => {
    await mount(d);
    await d.waitFor(() => d.q('[data-pm-detail="cli:claude"]'), { what: 'Claude' });
    assert.ok(d.requests.some((q) => q.url.includes('/api/admin/quota-hub')));
    assert.equal(d.qa('[data-plan-usage]').length, 0);
  });
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: withHub(() => ({ available: false, error: 'unreachable', checked_at: 1 })) }, async (d) => {
    await mount(d);
    const none = await d.waitFor(() => d.q('[data-plan-usage="claude"] [data-plan-usage-none]'), { what: 'the line' });
    assert.match(none.textContent, /can’t be read right now/);
  });
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: withHub(hub, { role: 'member' }) }, async (d) => {
    await mount(d);
    await d.waitFor(() => d.q('[data-pm-detail="cli:claude"]'), { what: 'Claude for a member' });
    assert.equal(d.requests.filter((q) => q.url.includes('/api/admin/')).length, 0);
    assert.equal(d.qa('[data-plan-usage]').length, 0);
  });
});

test('a card left open drops a window when it ends, and asks again then and when the page comes back into view', async () => {
  let asked = 0;
  const soon = () => { asked += 1; return { available: true, checked_at: Date.now(), providers: [{ provider: 'claude', meters: [
    { window_minutes: 300, scope: null, state: 'OK', used_pct: asked === 1 ? 97 : 3, resets_at: new Date(Date.now() + (asked === 1 ? 1500 : HOUR)).toISOString(), age_s: 60 }] }] }; };
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: withHub(soon) }, async (d) => {
    await mount(d);
    const text = () => d.q('[data-plan-usage="claude"]')?.textContent ?? '';
    await d.waitFor(() => /97% used/.test(text()), { what: '97%' });
    assert.equal(asked, 1);
    await d.settle(1800);
    await d.waitFor(() => /3% used/.test(text()) && !/97%/.test(text()), { what: `the new window (asked ${asked}, ${text()})` });
    assert.equal(asked, 2);
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => asked === 3, { what: 'asked again on return' });
  });
});

test('before the sign-in a provider says only that: no switch, no "% used", also when it was switched off; the agents keep the numbers', async () => {
  for (const enabled of [true, false]) {
    await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: withHub(hub, { cli: { claude: { state: 'signed_out', plan: null, email: null, enabled } } }) }, async (d) => {
      await mount(d);
      await d.click(await d.waitFor(() => d.q('[data-pm-row="cli:claude"] button'), { what: 'the Claude row' }));
      const detail = await d.waitFor(() => d.q('[data-pm-detail="cli:claude"]'), { what: 'Claude' });
      await d.waitFor(() => d.requests.some((q) => q.url.includes('/api/admin/quota-hub')), { what: 'the hub asked' });
      await d.settle(100);
      assert.equal(d.q('[data-pm-row="cli:claude"] [data-pm-switch]'), null, 'no switch in the list');
      assert.equal(detail.querySelector('[data-pm-switch]'), null, 'and none beside it');
      assert.ok(!/% used/.test(detail.textContent), 'nothing is said to be used');
      assert.match(status(d, 'cli:claude'), /not signed in/i, 'the row says what is so, never Off');
      await d.click(d.q('[data-pm-row="agents"] button'));
      const all = await d.waitFor(() => d.q('[data-plan-usage="all"]'), { what: 'the plans, with the agents that use them' });
      assert.match(all.textContent, /12% used/);
    });
  }
});

test('Gemini, whose program often cannot say whether it is signed in, keeps its switch', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([], { cli: { agy: { state: 'unknown', checkedAt: 1 } } }) }, async (d) => {
    await mount(d);
    assert.ok(await d.waitFor(() => d.q('[data-pm-row="cli:agy"] [data-pm-switch]'), { what: 'the Gemini switch' }));
  });
});
