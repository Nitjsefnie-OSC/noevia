'use strict';
// Settings > Providers & Models (S4b): the two-pane page. Every old control is reachable from a row, the on/off switches only ever
// call the S4a switch routes (never a sign-out, a delete or a key change), and a member sees no administrator request.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CLI = [
  { cli: 'claude', title: 'Claude', via: 'Claude Code', installed: true, version: '2.1.40', state: 'signed_in', plan: 'Max', email: 'u…@example.com', checkedAt: null, canSignIn: true, enabled: true, loginId: null },
  { cli: 'agy', title: 'Gemini', via: 'Antigravity', installed: true, version: '1.4.2', state: 'signed_out', plan: null, email: null, checkedAt: null, canSignIn: true, enabled: true, loginId: null },
  { cli: 'codex', title: 'ChatGPT', via: 'Codex', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
  { cli: 'freebuff', title: 'Freebuff', via: 'terminal only', installed: false, version: null, state: 'not_installed', plan: null, email: null, checkedAt: null, canSignIn: false, enabled: true, loginId: null },
];

function makeHandler(calls) {
  const cli = CLI.map((p) => ({ ...p }));
  const off = new Set();
  const machines = () => ({
    machines: [
      { id: 'local', builtIn: true, name: null, address: null, services: [] },
      { id: 'm-1', name: 'Garage box', address: 'machine-a:8080', services: ['chatFast'], ...(off.has('m-1') ? { enabled: false } : {}) },
    ],
    services: [],
    health: { services: {}, machines: { local: 'up', 'm-1': 'up' } },
  });
  return (rel, method, body) => {
    if (rel === '/api/features') return { flags: { aiPane: true, aiProviders: true, cliSignIn: true } };
    if (rel === '/api/cli-providers') return { providers: cli };
    const parsed = typeof body === 'string' ? JSON.parse(body || 'null') : body;
    const sw = /^\/api\/cli-providers\/(\w+)\/enabled$/.exec(rel);
    if (sw && method === 'PUT') {
      calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
      const row = cli.find((p) => p.cli === sw[1]);
      row.enabled = parsed.enabled;
      return { cli: row.cli, enabled: row.enabled };
    }
    if (rel === '/api/providers') return { providers: [
      { id: 'builtin-local', label: 'Local', baseUrl: 'http://127.0.0.1:8000/v1', enabled: true, isDefault: true },
      { id: 'p1', label: 'OpenAI', baseUrl: 'https://api.openai.com/v1', apiKeyMasked: 'sk-…abcd', defaultModel: 'gpt-x', enabled: true },
    ] };
    if (/^\/api\/providers\/p1$/.test(rel) && method === 'PUT') { calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`); return { id: 'p1', label: 'OpenAI', enabled: parsed.enabled }; }
    if (rel.startsWith('/api/models/machines')) {
      if (method === 'POST') {
        calls.push(`${method} ${rel} ${JSON.stringify(parsed)}`);
        const b = parsed;
        if (b.action === 'enable') { if (b.enabled) off.delete(b.id); else off.add(b.id); }
      }
      return machines();
    }
    if (rel.startsWith('/api/code/harnesses')) return { harnesses: [] };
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
    assert.deepEqual(rowIds(d), ['local', 'cli:claude', 'cli:agy', 'cli:codex', 'cli:freebuff', 'api:p1', 'machine:m-1', 'agents', 'add']);
    // Switches sit on the rows that can be switched; Freebuff, the local engine, the agents and Add provider have none.
    assert.deepEqual(d.qa('[data-pm-row] [data-pm-switch]').map((s) => s.getAttribute('data-pm-switch')), ['cli:claude', 'cli:agy', 'cli:codex', 'api:p1', 'machine:m-1']);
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

test('picking a saved service shows its details with Edit and Remove; Add provider opens the add form', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.click(await d.waitFor(() => d.q('[data-pm-row="api:p1"] button'), { what: 'the service row' }));
    const detail = await d.waitFor(() => d.q('[data-api-provider-detail="p1"]'), { what: 'the details' });
    assert.match(detail.textContent, /api\.openai\.com/);
    assert.ok(detail.querySelector('[data-api-provider-edit]') && detail.querySelector('[data-api-provider-remove]'));
    await d.click(d.q('[data-add-service]'));
    await d.waitFor(() => d.q('form[aria-label="Add an AI service"]'), { what: 'the add form' });
  });
});

test('a member sees their own sign-ins and services but no machines and sends no administrator request', async () => {
  await withDom(server, { role: 'member', hash: '#/settings/providers', handler: makeHandler([]) }, async (d) => {
    await mount(d);
    await d.waitFor(() => rowIds(d).includes('cli:claude'), { what: 'the sign-ins' });
    assert.ok(!rowIds(d).some((r) => r.startsWith('machine:')));
    assert.ok(!d.qa('[data-pm-row] [data-pm-switch]').some((s) => /^(api|machine):/.test(s.getAttribute('data-pm-switch'))), 'no administrator switches');
    assert.deepEqual(d.requests.filter((r) => /^\/api\/(admin\/|models\/machines)/.test(r.url)), []);
  });
});
