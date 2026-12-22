'use strict';
// Tests for UX blocker #4127:
// - 1-click "Add a model service" from ModelPicker (desktop + mobile), EngineDrawer, and Engine (Models & connections)
// - Deep link #/engine/add-service opens the form immediately
// - Real reachability badges (no fake Connected state), live check on connect & manual Check button, ProviderKept -> Unreachable
// - Admin vs member permission boundaries (shared rows read-only for members, member hint, server origin refusal)
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

function makeWorld({ role = 'admin', aiProviders = false, providers = [], statusEntries = [], failTestFor = [], failDeleteFor = [], denyUnapproved = false } = {}) {
  let rows = providers.map((p) => ({ ...p }));
  const calls = [];
  const handler = (rel, method = 'GET', body = null) => {
    const p = rel.split('?')[0];
    calls.push({ method, p, body });
    if (p === '/api/features') return { flags: { aiProviders, aiPane: aiProviders, engineView: true } };
    if (p === '/api/models/installed') return [{ name: 'synth-local', sizeGB: 4.1, maxContext: 32768, loaded: true, failed: false, labels: ['chatFast'] }];
    if (p === '/api/models') return [];
    if (p === '/api/auto-roles') return { configured: true, roles: { fast: 'synth-local', smart: 'synth-local' } };
    if (p === '/api/routing-default') return { routing: 'auto' };
    if (p === '/api/routing-mode') return { enabled: true, mode: 'local' };
    if (p === '/api/reasoning-settings') return { default: 'default', admin: role === 'admin' };
    if (p === '/api/stats') return { up: true };
    if (p === '/api/machines') return { machines: [], services: [], health: { machines: {} } };
    if (p === '/api/cli-providers') return { providers: [] };
    if (p === '/api/providers/status') {
      if (!aiProviders) return json({ error: 'not found' }, 404);
      return { providers: statusEntries };
    }
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/providers/chatgpt') return { state: 'not-connected' };
    if (p === '/api/providers' && method === 'GET') return { providers: rows };
    if (p === '/api/providers' && method === 'POST') {
      if (body?.shared && role !== 'admin') return json({ error: 'administrator required for shared providers' }, 403);
      if (denyUnapproved && role !== 'admin') return json({ error: 'Provider origin is not approved for member connections; contact an administrator.' }, 400);
      const created = { id: `prov-${rows.length + 1}`, label: body.label, baseUrl: body.baseUrl.replace(/\/+$/, ''), defaultModel: body.defaultModel || '', apiKeyMasked: body.apiKey ? '••••1234' : '', shared: !!body.shared };
      rows = [...rows, created];
      return json(created, 201);
    }
    if (p === '/api/providers/test' && method === 'POST') {
      const url = String(body?.baseUrl || '');
      if (failTestFor.some((needle) => url.includes(needle))) return json({ error: 'fetch failed' }, 502);
      return { ok: true, models: ['m-alpha', 'm-beta'] };
    }
    const delMatch = /^\/api\/providers\/([^/]+)$/.exec(p);
    if (delMatch && method === 'DELETE') {
      if (failDeleteFor.some((needle) => needle === delMatch[1])) return json({ error: 'delete failed' }, 500);
      rows = rows.filter((r) => r.id !== delMatch[1]);
      return { ok: true };
    }
    if (p === '/api/connectors') return [];
    if (p === '/api/agent-providers') return { providers: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    return undefined;
  };
  return { handler, calls, getRows: () => rows };
}

test('EngineDrawer shows Add a model service CTA and navigates directly to #/engine/add-service', async () => {
  const w = makeWorld({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: w.handler }, async (d) => {
    const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
    const { EngineDrawer } = await d.ssr('/src/v2/surfaces/EngineDrawer.tsx');
    let closed = false;
    const shell = {
      isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen: () => {},
      openHistory: () => {}, openSettings: () => {}, layout: { preset: 'standard', rail: [], agentRail: [], agentRecent: [] }, setLayout: () => {},
      setEngineDrawerOpen: () => {},
    };
    await d.mount(
      d.React.createElement(
        ShellContext.Provider,
        { value: shell },
        d.React.createElement(EngineDrawer, { open: true, onOpenChange: (o) => { if (!o) closed = true; } }),
      ),
    );
    const btn = await d.waitFor(() => d.q('[data-engine-drawer-add-service]'), { what: 'Add a model service CTA in drawer' });
    assert.match(btn.textContent, /Add a model service/);
    await d.click(btn);
    await d.settle(100);
    assert.equal(closed, true, 'drawer closes on click');
    assert.equal(d.w.location.hash, '#/engine/add-service', 'navigates straight to add-service');
  });
});

test('ModelPicker desktop footer has visible Add a model service button navigating to #/engine/add-service', async () => {
  const w = makeWorld({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: w.handler }, async (d) => {
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker)));
    await d.click(await d.waitFor(() => d.q('[data-model-picker-trigger], button[aria-haspopup]'), { what: 'picker trigger' }));
    const addBtn = await d.waitFor(() => d.q('[data-picker-add-service]'), { what: 'visible Add a model service button in picker footer' });
    assert.match(addBtn.textContent, /Add a model service/);
    await d.click(addBtn);
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/engine/add-service', 'opens add-service directly');
  });
});

test('Engine Models & connections: #/engine/add-service opens form immediately and header button works', async () => {
  const w = makeWorld({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/engine/add-service', handler: w.handler }, async (d) => {
    const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
    invalidateModelReads();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    const form = await d.waitFor(() => d.q('[data-add-service-form] form'), { what: 'add service form auto-opened' });
    assert.ok(form, 'form is already open on #/engine/add-service');
    assert.ok(d.q('[data-engine-add-service]'), 'header Add a model service button is visible');
  });
});

test('ProvidersSection shows real reachability (no fake Connected), updates on connect, Check button, and ProviderKept -> Unreachable', async () => {
  const w = makeWorld({
    role: 'admin',
    aiProviders: false,
    providers: [{ id: 'p-existing', label: 'Existing Box', baseUrl: 'http://192.0.2.5:8080/v1', apiKeyMasked: '', shared: false }],
    failTestFor: ['dead-box'],
  });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    const existing = await d.waitFor(() => d.q('[data-provider-row-item="p-existing"]'), { what: 'existing row' });
    assert.equal(existing.getAttribute('data-provider-reachability'), 'unknown', 'unchecked row is not faked as Connected');
    assert.match(existing.textContent, /Not checked/);
    assert.doesNotMatch(existing.textContent, /Connected/);

    // Check button probes real /api/providers/test and updates row to Reachable
    await d.click(d.q('[data-provider-check="p-existing"]'));
    await d.waitFor(() => d.q('[data-provider-row-item="p-existing"]')?.getAttribute('data-provider-reachability') === 'reachable', { what: 'row becomes reachable' });
    assert.match(d.q('[data-provider-status-badge="p-existing"]').textContent, /Reachable · 2 models/);

    // Add a new reachable service -> row appears marked Reachable
    await d.click(d.q('[data-providers-add-btn]'));
    const input = (label) => [...d.qa('[data-add-service-form] form label')].find((l) => l.textContent.startsWith(label))?.querySelector('input');
    await d.setValue(input('Name'), 'Shed Box');
    await d.setValue(input('Web address of the service'), 'http://192.0.2.9:8080/v1');
    await d.click([...d.qa('[data-add-service-form] button')].find((b) => /Connect this service/.test(b.textContent)));
    await d.waitFor(() => d.q('[data-provider-row-item="prov-2"]')?.getAttribute('data-provider-reachability') === 'reachable', { what: 'new row marked reachable' });
    assert.match(d.q('[data-provider-status-badge="prov-2"]').textContent, /Reachable · 2 models/);
  });

  // ProviderKept (test failed AND delete failed) -> kept row is unmistakably Unreachable
  const wKept = makeWorld({
    role: 'admin',
    aiProviders: false,
    failTestFor: ['dead-box'],
    failDeleteFor: ['prov-1'],
  });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: wKept.handler }, async (d) => {
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    await d.click(await d.waitFor(() => d.q('[data-providers-add-btn]'), { what: 'add button' }));
    const input = (label) => [...d.qa('[data-add-service-form] form label')].find((l) => l.textContent.startsWith(label))?.querySelector('input');
    await d.setValue(input('Name'), 'Dead Box');
    await d.setValue(input('Web address of the service'), 'http://dead-box.example:8080/v1');
    await d.click([...d.qa('[data-add-service-form] button')].find((b) => /Connect this service/.test(b.textContent)));
    await d.waitFor(() => d.q('[data-provider-row-item="prov-1"]')?.getAttribute('data-provider-reachability') === 'unreachable', { what: 'kept row marked unreachable' });
    assert.match(d.q('[data-provider-status-badge="prov-1"]').textContent, /Unreachable/);
  });
});

test('Member permissions: shared rows are read-only, add form shows member hint and hides Share, server denial surfaces', async () => {
  const w = makeWorld({
    role: 'member',
    aiProviders: true,
    denyUnapproved: true,
    providers: [
      { id: 'p-shared', label: 'Shared Team', shared: true },
      { id: 'p-own', label: 'My Cloud', baseUrl: 'https://api.example.com/v1', apiKeyMasked: '••••9999', shared: false },
    ],
    statusEntries: [
      { id: 'p-shared', status: 'ready', checkedAt: Date.now(), models: [{ id: 's1', kind: 'chat' }] },
      { id: 'p-own', status: 'error', reason: 'unavailable', error: 'fetch failed', checkedAt: Date.now(), models: [] },
    ],
  });
  await withDom(server, { role: 'member', hash: '#/engine', handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    await d.waitFor(() => d.q('[data-provider-row-item="p-shared"]'), { what: 'rows loaded' });
    await d.waitFor(() => d.q('[data-provider-row-item="p-own"]')?.getAttribute('data-provider-reachability') === 'unreachable', { what: 'status applied' });
    assert.equal(d.q('[data-provider-row-item="p-shared"]').getAttribute('data-provider-reachability'), 'reachable');
    assert.equal(d.q('[data-provider-check="p-shared"]'), null, 'member cannot probe shared row');
    assert.equal(d.q('[data-provider-row-item="p-shared"] button[aria-label^="Change"]'), null, 'member cannot edit shared row');
    assert.equal(d.q('[data-provider-row-item="p-shared"] button[aria-label^="Remove"]'), null, 'member cannot delete shared row');
    assert.ok(d.q('[data-provider-check="p-own"]'), 'member can check own private row');
    assert.match(d.q('[data-provider-row-item="p-own"]').textContent, /Unreachable/);

    // Member add form hides Share checkbox, shows member hint, and surfaces server origin refusal
    await d.click(d.q('[data-providers-add-btn]'));
    assert.match(d.q('[data-add-service-form]').textContent, /Members can add approved addresses/);
    assert.doesNotMatch(d.q('[data-add-service-form]').textContent, /Share with everyone on this server/);
    const input = (label) => [...d.qa('[data-add-service-form] form label')].find((l) => l.textContent.startsWith(label))?.querySelector('input');
    await d.setValue(input('Name'), 'LAN Box');
    await d.setValue(input('Web address of the service'), 'http://192.0.2.42:8080/v1');
    await d.click([...d.qa('[data-add-service-form] button')].find((b) => /Connect this service/.test(b.textContent)));
    const alert = await d.waitFor(() => d.q('[data-add-service-form] [role="alert"]'), { what: 'server denial alert' });
    assert.match(alert.textContent, /not approved for member connections/i);
  });
});

test('ProvidersModelsPane shows real reachability from /api/providers/status and never fakes Connected', async () => {
  const w = makeWorld({
    role: 'admin',
    aiProviders: true,
    providers: [
      { id: 'p-ok', label: 'Good Box', baseUrl: 'http://192.0.2.1:8080/v1', defaultModel: 'g1', enabled: true },
      { id: 'p-bad', label: 'Bad Box', baseUrl: 'http://192.0.2.2:8080/v1', defaultModel: 'b1', enabled: true },
      { id: 'p-unk', label: 'New Box', baseUrl: 'http://192.0.2.3:8080/v1', defaultModel: 'u1', enabled: true },
    ],
    statusEntries: [
      { id: 'p-ok', status: 'ready', checkedAt: Date.now(), models: [{ id: 'g1', kind: 'chat' }] },
      { id: 'p-bad', status: 'error', reason: 'unavailable', error: 'connection refused', checkedAt: Date.now(), models: [] },
    ],
  });
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler: w.handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));
    await d.waitFor(() => d.q('[data-pm-row="api:p-bad"] [data-pm-status]')?.textContent.trim() === 'Unreachable', { what: 'bad box shows Unreachable' });
    assert.equal(d.q('[data-pm-row="api:p-ok"] [data-pm-status]').textContent.trim(), 'Reachable');
    await d.click(d.q('[data-pm-row="api:p-ok"] button'));
    await d.waitFor(() => d.q('[data-api-provider-status-badge="p-ok"]'), { what: 'detail badge for p-ok' });
    assert.match(d.q('[data-api-provider-status-badge="p-ok"]').textContent, /Reachable · 1 model/);
    assert.equal(d.q('[data-pm-row="api:p-bad"] [data-pm-status]').textContent.trim(), 'Unreachable');
    assert.equal(d.q('[data-pm-row="api:p-unk"] [data-pm-status]').textContent.trim(), 'Not checked');
    assert.doesNotMatch(d.q('[data-pm-row="api:p-unk"]').textContent, /Connected/);
  });
});

test('resolveProviderReachability respects checkedAt precedence and maps not_approved/invalid_url to attention', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine', handler: makeWorld().handler }, async (d) => {
    const { resolveProviderReachability } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    const { t } = await d.ssr('/src/v2/i18n/index.ts');
    const prov = { id: 'p1', label: 'Box', baseUrl: 'http://192.0.2.1:8080/v1', enabled: true };

    // Older liveReach must NOT shadow newer serverStatus (e.g. Recheck reports provider down)
    const down = resolveProviderReachability(
      prov,
      { state: 'reachable', modelCount: 2, checkedAt: 1000 },
      { id: 'p1', status: 'error', reason: 'unavailable', error: 'connection refused', checkedAt: 2000, models: [] },
      t,
    );
    assert.equal(down.state, 'unreachable');
    assert.equal(down.detail, 'connection refused');

    // Older liveReach without modelCount must NOT shadow newer serverStatus that has modelCount
    const withCount = resolveProviderReachability(
      prov,
      { state: 'reachable', checkedAt: 1000 },
      { id: 'p1', status: 'ready', checkedAt: 2000, models: [{ id: 'a', kind: 'chat' }, { id: 'b', kind: 'chat' }] },
      t,
    );
    assert.equal(withCount.state, 'reachable');
    assert.match(withCount.label, /2 models/);

    // Newer liveReach beats older serverStatus
    const newerLive = resolveProviderReachability(
      prov,
      { state: 'reachable', modelCount: 1, checkedAt: 3000 },
      { id: 'p1', status: 'error', reason: 'unavailable', error: 'old error', checkedAt: 2000, models: [] },
      t,
    );
    assert.equal(newerLive.state, 'reachable');
    assert.match(newerLive.label, /1 model/);

    // Active checking state always wins
    const checking = resolveProviderReachability(
      prov,
      { state: 'checking', checkedAt: 500 },
      { id: 'p1', status: 'ready', checkedAt: 9000, models: [] },
      t,
    );
    assert.equal(checking.state, 'checking');

    // not_approved and invalid_url map to attention with detail text
    const notApproved = resolveProviderReachability(
      prov,
      undefined,
      { id: 'p1', status: 'error', reason: 'not_approved', error: 'origin blocked', checkedAt: 2000, models: [] },
      t,
    );
    assert.equal(notApproved.state, 'attention');
    assert.equal(notApproved.label, 'Needs attention');
    assert.equal(notApproved.detail, 'origin blocked');

    const invalidUrl = resolveProviderReachability(
      prov,
      undefined,
      { id: 'p1', status: 'error', reason: 'invalid_url', error: 'bad url', checkedAt: 2000, models: [] },
      t,
    );
    assert.equal(invalidUrl.state, 'attention');
    assert.equal(invalidUrl.detail, 'bad url');
  });
});

test('resolveSettingsPage preserves #add-service fragment for desktop Settings Engine', async () => {
  await withDom(server, { role: 'admin', hash: '#/settings/engine#add-service', handler: makeWorld().handler }, async (d) => {
    const { resolveSettingsPage } = await d.ssr('/src/v2/lib/settings-search.ts');
    assert.deepEqual(resolveSettingsPage('engine', true, 'add-service'), { page: 'Engine', sectionId: null, canonical: null });
    assert.deepEqual(resolveSettingsPage('engine', false, 'add-service'), { page: 'Engine', sectionId: null, canonical: null });
  });
});

test('Engine Models & connections: clicking header Add a model service button on plain #/engine opens form', async () => {
  const w = makeWorld({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
    invalidateModelReads();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    const btn = await d.waitFor(() => d.q('[data-engine-add-service]'), { what: 'header Add button' });
    assert.equal(d.q('[data-add-service-form]'), null, 'form starts closed on #/engine');
    await d.click(btn);
    const form = await d.waitFor(() => d.q('[data-add-service-form] form'), { what: 'form opens after header click' });
    assert.ok(form);
  });
});

test('Mobile ModelPicker sheet shows visible Add a model service button navigating to #/engine/add-service', async () => {
  const w = makeWorld({ role: 'admin' });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: w.handler }, async (d) => {
    Object.defineProperty(d.w, 'innerWidth', { configurable: true, value: 390 });
    d.w.matchMedia = (q) => ({
      matches: /max-width:\s*767|max-width:\s*768|pointer:\s*coarse/i.test(q),
      media: q,
      addEventListener() {},
      removeEventListener() {},
      addListener() {},
      removeListener() {},
    });
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { ModelPicker } = await d.ssr('/src/v2/components/ModelPicker.tsx');
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ModelPicker)));
    await d.click(await d.waitFor(() => d.q('button[aria-haspopup]'), { what: 'mobile picker trigger' }));
    const addBtn = await d.waitFor(() => d.q('[data-model-picker="mobile"] [data-rail-add]'), { what: 'mobile Add button' });
    assert.match(addBtn.getAttribute('aria-label'), /Add a model service/);
    assert.equal(addBtn.textContent.trim(), 'Add', 'one short word to read, the full name for a screen reader');
    await d.click(addBtn);
    await d.settle(100);
    assert.equal(d.w.location.hash, '#/engine/add-service');
  });
});

test('ProvidersSection: stale Check probe does not overwrite newer probe, external rows are read-only, no duplicate Unreachable text', async () => {
  let probeCall = 0;
  let resolveFirst;
  let resolveSecond;
  const rows = [
    { id: 'p-race', label: 'Race Box', baseUrl: 'http://192.0.2.20:8080/v1', apiKeyMasked: '', shared: false },
    { id: 'p-ext', label: 'External Row', baseUrl: 'http://192.0.2.21:8080/v1', apiKeyMasked: '', shared: false, external: true },
  ];
  const handler = (rel, method = 'GET') => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiProviders: false } };
    if (p === '/api/providers' && method === 'GET') return { providers: rows };
    if (p === '/api/providers/p-race' && method === 'PUT') return { ...rows[0], label: 'Race Box v2' };
    if (p === '/api/providers/test' && method === 'POST') {
      probeCall += 1;
      if (probeCall === 1) return new Promise((r) => { resolveFirst = r; });
      if (probeCall === 2) return new Promise((r) => { resolveSecond = r; });
      return json({ error: 'Unreachable' }, 502);
    }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    await d.waitFor(() => d.q('[data-provider-row-item="p-ext"]'), { what: 'rows loaded' });

    // External row has no Check / Edit / Remove buttons
    assert.equal(d.q('[data-provider-check="p-ext"]'), null, 'external row hides Check');
    assert.equal(d.q('[data-provider-row-item="p-ext"] button[aria-label^="Change"]'), null, 'external row hides Edit');
    assert.equal(d.q('[data-provider-row-item="p-ext"] button[aria-label^="Remove"]'), null, 'external row hides Remove');

    // Start slow probe #1, then edit-save or start probe #2; resolve #2 as Reachable (3 models), then #1 as Unreachable
    await d.click(d.q('[data-provider-check="p-race"]'));
    await d.waitFor(() => typeof resolveFirst === 'function', { what: 'first probe started' });
    // Trigger second probe via direct check button re-enable? Wait: button is disabled while checking,
    // so simulate edit -> save bumping probeSeq while probe #1 is still in flight!
    await d.click(d.q('[data-provider-row-item="p-race"] button[aria-label^="Change"]'));
    const nameInput = await d.waitFor(() => [...d.qa('[data-provider-row-item="p-race"] form label')].find((l) => l.textContent.startsWith('Name'))?.querySelector('input'), { what: 'edit name input' });
    await d.setValue(nameInput, 'Race Box v2');
    // Save (no address/key change -> no re-probe -> clears liveReach and bumps probeSeq!)
    await d.click([...d.qa('[data-provider-row-item="p-race"] form button')].find((b) => /Save changes/.test(b.textContent)));
    await d.waitFor(() => d.q('[data-provider-row-item="p-race"]')?.getAttribute('data-provider-reachability') === 'unknown', { what: 'save clears checking state' });

    // Now resolve the stale first probe: it MUST be ignored!
    resolveFirst(json({ ok: true, models: ['stale-model'] }, 200));
    await d.settle(80);
    assert.equal(d.q('[data-provider-row-item="p-race"]').getAttribute('data-provider-reachability'), 'unknown', 'stale probe ignored after save');

    // Trigger probe #3 returning fallback "Unreachable" -> status line must not duplicate "Unreachable — Unreachable"
    await d.click(d.q('[data-provider-check="p-race"]'));
    await d.waitFor(() => typeof resolveSecond === 'function', { what: 'probe 2 started' });
    resolveSecond(json({ error: 'Unreachable' }, 502));
    await d.waitFor(() => d.q('[data-provider-row-item="p-race"]')?.getAttribute('data-provider-reachability') === 'unreachable', { what: 'probe 2 failed' });
    assert.doesNotMatch(d.q('[role="status"]').textContent, /Unreachable — Unreachable/);
  });
});

test('ProvidersModelsPane: recheck replaces stale liveReach, failed refresh clears serverStatus, onSavedProbe updates detail', async () => {
  let statusCall = 0;
  let failRefresh = false;
  let testResult = { ok: true, models: ['m1', 'm2'] };
  const rows = [
    { id: 'p-1', label: 'Primary Box', baseUrl: 'http://192.0.2.30:8080/v1', defaultModel: 'm1', enabled: true },
  ];
  const handler = (rel, method = 'GET') => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiProviders: true, aiPane: true, engineView: true } };
    if (p === '/api/providers' && method === 'GET') return { providers: rows };
    if (p === '/api/providers' && /^PUT$/.test(method)) return { ...rows[0], label: 'Primary Box' };
    if (p.startsWith('/api/providers/') && method === 'PUT') return { ...rows[0], label: 'Primary Box' };
    if (p === '/api/providers/test' && method === 'POST') return testResult;
    if (p === '/api/providers/status') {
      statusCall += 1;
      if (failRefresh) return json({ error: 'status unavailable' }, 502);
      if (statusCall === 1) {
        return { providers: [{ id: 'p-1', status: 'ready', checkedAt: 1000, models: [{ id: 'm1', kind: 'chat' }] }] };
      }
      return { providers: [{ id: 'p-1', status: 'error', reason: 'unavailable', error: 'port closed', checkedAt: 5000, models: [] }] };
    }
    if (p === '/api/providers/drivers') return { drivers: [] };
    if (p === '/api/machines') return { machines: [], services: [], health: { machines: {} } };
    if (p === '/api/cli-providers') return { providers: [] };
    if (p === '/api/agent-providers') return { providers: [] };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/settings/providers', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SettingsPage } = await d.ssr('/src/v2/shell/SettingsPage.tsx');
    const { useTheme } = await d.ssr('/src/v2/shell/theme.ts');
    const { useLayout } = await d.ssr('/src/v2/shell/layout.ts');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const Host = () => d.React.createElement(SettingsPage, { themeState: useTheme(), layoutState: useLayout(), onResetUi() {} });
    await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(Host)));

    await d.waitFor(() => d.q('[data-pm-row="api:p-1"] [data-pm-status]')?.textContent.trim() === 'Reachable', { what: 'initial status Ready' });
    await d.click(d.q('[data-pm-row="api:p-1"] button'));
    await d.click(await d.waitFor(() => d.q('[data-api-provider-check]'), { what: 'detail Check button' }));
    await d.waitFor(() => /Reachable · 2 models/.test(d.q('[data-api-provider-status-badge="p-1"]')?.textContent || ''), { what: 'live check sets 2 models' });

    // Trigger Recheck: server status now reports Unreachable -> MUST replace liveReach!
    await d.click([...d.qa('button')].find((b) => /Check again/.test(b.textContent)));
    await d.waitFor(() => d.q('[data-pm-row="api:p-1"] [data-pm-status]')?.textContent.trim() === 'Unreachable', { what: 'recheck replaces stale liveReach' });
    assert.match(d.q('[data-api-provider-status-badge="p-1"]').textContent, /Unreachable/);
    assert.match(d.q('[data-api-provider-detail="p-1"]').textContent, /port closed/);

    // Failed refresh clears old serverStatus instead of retaining stale cached status
    failRefresh = true;
    await d.click([...d.qa('button')].find((b) => /Check again/.test(b.textContent)));
    await d.waitFor(() => d.q('[data-pm-row="api:p-1"] [data-pm-status]')?.textContent.trim() === 'Not checked', { what: 'failed refresh clears stale status' });
  });
});

test('Member 403 refusal on POST /api/providers/test surfaces as Unreachable with error detail', async () => {
  const handler = (rel, method = 'GET') => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiProviders: false } };
    if (p === '/api/providers' && method === 'GET') {
      return { providers: [{ id: 'p-own', label: 'Own Service', baseUrl: 'https://api.example.com/v1', shared: false }] };
    }
    if (p === '/api/providers/test' && method === 'POST') {
      return json({ error: 'Only an administrator can check this service.' }, 403);
    }
    return undefined;
  };
  await withDom(server, { role: 'member', hash: '#/engine', handler }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection));
    await d.click(await d.waitFor(() => d.q('[data-provider-check="p-own"]'), { what: 'member Check button' }));
    await d.waitFor(() => d.q('[data-provider-row-item="p-own"]')?.getAttribute('data-provider-reachability') === 'unreachable', { what: 'row becomes unreachable on 403' });
    assert.match(d.q('[data-provider-row-item="p-own"]').textContent, /Only an administrator can check this service\./);
    assert.doesNotMatch(d.q('[data-provider-row-item="p-own"]').textContent, /UnreachableUnreachable/);
  });
});
