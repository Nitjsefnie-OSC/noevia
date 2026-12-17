'use strict';
// L43 PR 1 verification (Directives 1, 2, 3, 5 + T2 & delta T2 regressions):
// - D1: single top mode row (Agents | Chat | Diary | Make), no duplicate second mode bar.
// - D2: sidebar header waveform toggle removed; top-right Engine pill is the sole Engine entry
//       (with aria-controls only when drawer is open).
// - D3: Engine pill opens right-side drawer (bottom sheet with max-h-sheet + Close button on phone)
//       without navigating away; polling stops when closed with zero extra fetch on close;
//       consistent inference-GPU VRAM & "Engine CPU" fallback telemetry;
//       two honest role pickers (Everyday model = fast, Complex model = smart) with unset-fast backfill,
//       remote-machine optional role guard (judgePicker parity), and Manual-mode hint;
//       routing buttons disabled until loaded (null initial state) + load error alert on failure;
//       per-model Load/Unload list hides sidecarProtected rows, uses modelErrorText, avoids double refresh;
//       member authz; Esc & outside-click close; bottom CTA opens the Models page.
// - D5: switching to Hermes/n8n auto-collapses sidebar and restores user's saved preference on return.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1024 ** 3;

function makeHandler({
  admin = true,
  initialRouting = 'auto',
  initialRoles = { fast: 'synth-fast', smart: 'synth-smart' },
  machineModels = [],
  failRolesPut = false,
  failRoutingGet = false,
  failLoadCode = null,
  rolesGate = null,
  routingGate = null,
  devicesCpu = null,
  includeOtherGpu = true,
} = {}) {
  let routing = initialRouting;
  let effort = 'default';
  let roles = { ...initialRoles };
  const models = [
    { name: 'synth-smart', kind: 'chat', labels: [], loaded: true, sizeGB: 14.5, maxContext: 131072 },
    { name: 'synth-fast', kind: 'chat', labels: [], loaded: false, sizeGB: 4.8, maxContext: 65536 },
    { name: 'synth-sidecar', kind: 'chat', labels: [], loaded: true, sidecarProtected: true, sizeGB: 2.0, maxContext: 16384 },
    { name: 'synth-remote', kind: 'chat', labels: [], loaded: true, servedElsewhere: true, sizeGB: 32.0, maxContext: 65536 },
  ];
  const calls = { routing: [], routingGets: 0, roles: [], effort: [], load: [], unload: [], stats: 0, devices: 0, adminReads: [] };
  const handler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { engineView: true, agents: true, diary: true, workspaceHermes: true, workspaceN8n: true }, features: [] };
    if (p === '/app/hermes/' || p === '/app/hermes/api/health' || p === '/app/n8n/' || p === '/app/n8n/healthz') return { ok: true };
    if (p === '/api/agents/summary') return { running: 0, pendingApprovals: 0, unread: 0 };
    if (p === '/api/agents/home') return { agents: [], recent: [], pendingApprovals: 0 };
    if (p === '/api/channels') return { channels: [] };
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/models/installed') return models;
    if (p === '/api/auto-roles' && method === 'GET') {
      const reply = { configured: true, roles, ...(machineModels.length ? { machineModels } : {}) };
      if (rolesGate) return rolesGate.then(() => reply);
      return reply;
    }
    if (p === '/api/auto-roles' && method === 'PUT') {
      calls.roles.push(body);
      if (failRolesPut) return json({ error: 'Role rejected' }, 400);
      roles = { ...roles, ...body };
      return { configured: true, roles };
    }
    if (p === '/api/routing-default' && method === 'GET') {
      calls.routingGets += 1;
      if (failRoutingGet) return json({ error: 'Down' }, 500);
      if (routingGate) return routingGate.then(() => ({ routing }));
      return { routing };
    }
    if (p === '/api/routing-default' && method === 'PUT') { routing = body.routing; calls.routing.push(routing); return { routing }; }
    if (p === '/api/reasoning-settings' && method === 'GET') return { default: effort, admin };
    if (p === '/api/reasoning-settings' && method === 'PUT') { effort = body.default; calls.effort.push(effort); return { default: effort, admin }; }
    if (p === '/api/models/load' && method === 'POST') {
      calls.load.push(body);
      if (failLoadCode) return json({ error: 'HTTP 503 raw backend trace', code: failLoadCode }, 503);
      const row = models.find((m) => m.name === body.name);
      if (row) row.loaded = true;
      return { ok: true };
    }
    if (p === '/api/models/unload' && method === 'POST') {
      calls.unload.push(body);
      const row = models.find((m) => m.name === body.name);
      if (row) row.loaded = false;
      return { ok: true };
    }
    if (p === '/api/stats') {
      calls.stats += 1;
      return {
        up: true, tokensPerSecond: 38.4, timeToFirstToken: 0.4, requestCount: 4,
        cpuPercent: 18, gpuPercent: null, vramGb: null, memoryGb: 10.2,
        inputTokens: 1200, outputTokens: 800,
      };
    }
    if (p === '/api/engine/devices') {
      calls.devices += 1;
      const devices = [
        { id: 'gpu0', kind: 'gpu', name: 'Synthetic GPU A', inference: true, utilPct: 64, memUsedBytes: Math.round(9.4 * GIB), memTotalBytes: 16 * GIB },
        { id: 'cpu', kind: 'cpu', name: null, utilPct: devicesCpu },
        { id: 'ram', kind: 'ram', name: null, memUsedBytes: 16 * GIB, memTotalBytes: 64 * GIB },
      ];
      if (includeOtherGpu) {
        devices.push({ id: 'igpu0', kind: 'igpu', name: 'Synthetic iGPU', inference: false, utilPct: 4, memUsedBytes: null, memTotalBytes: 16 * GIB });
      }
      return {
        measuredAt: new Date().toISOString(),
        activity: [{ model: 'synth-smart', machineId: 'engine', state: 'busy', tokensPerSecond: 38.4 }],
        machines: [{ machineId: 'engine', kind: 'engine', name: 'Synthetic Engine', source: 'local', windowMs: 500, devices }],
      };
    }
    if (p === '/api/model-manager/overview') { calls.adminReads.push(p); return { modelsDir: { path: '/models', disk: { free: 240 * GIB } } }; }
    if (p === '/api/models/machines') { calls.adminReads.push(p); return { machines: [{ id: 'engine', name: 'Synthetic Engine', services: ['llama'] }], services: [] }; }
    if (p === '/api/engine/placement') { calls.adminReads.push(p); return { measuredAt: new Date().toISOString(), models: [] }; }
    return undefined;
  };
  return { handler, calls };
}

const selectValue = (d, el, v) => d.act(async () => {
  Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(el, v);
  el.dispatchEvent(new d.w.Event('change', { bubbles: true }));
});

async function resetCaches(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  (await d.ssr('/src/v2/data/engine-devices-stream.ts')).resetDevicesStream();
}

async function mountShell(d) {
  await resetCaches(d);
  const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
  const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
  const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
  const E = d.React.createElement;
  await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
  await d.settle(120);
}

test('L43 D1/D2/D3: single mode row with Make, no waveform icon, QuickToggles aria-controls gating, consistent telemetry, two honest role pickers (fast & smart), Manual hint, and single-refresh mutations', async () => {
  let releaseRoles;
  let releaseRouting;
  const rolesGate = new Promise((r) => { releaseRoles = r; });
  const routingGate = new Promise((r) => { releaseRouting = r; });
  const { handler, calls } = makeHandler({ admin: true, rolesGate, routingGate, devicesCpu: null, includeOtherGpu: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('.mode-switch button'), { what: 'mode switch' });

    // D1: No duplicate simple bar; Make is in the single top mode row
    assert.equal(d.q('[data-simple-bar]'), null, 'no duplicate second mode bar');
    const modeBtns = d.qa('.mode-switch button').map((b) => b.textContent.trim());
    assert.deepEqual(modeBtns, ['Agents', 'Chat', 'Diary', 'Make'], 'single top mode row includes Make');

    // D2: No sidebar waveform icon; QuickToggles has NO orphan aria-controls while closed
    assert.equal(d.q('[data-live-panel-toggle]'), null, 'sidebar waveform icon removed');
    const engineBtn = d.q('[data-engine-entry] button');
    assert.ok(engineBtn, 'top-right Engine pill present');
    assert.equal(engineBtn.getAttribute('aria-controls'), null, 'no orphan aria-controls while drawer is closed');

    // D3: Click Engine pill -> opens drawer over #/chat without navigating away
    await d.click(engineBtn);
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'Engine drawer opened' });
    assert.equal(d.w.location.hash, '#/chat', 'opening drawer stays on current page');
    assert.equal(engineBtn.getAttribute('aria-controls'), 'v2-engine-drawer', 'aria-controls points to open drawer');
    assert.ok(d.w.document.getElementById('v2-engine-drawer'), 'referenced drawer id exists');

    // Routing buttons start disabled (null initial state) and role pickers stay disabled until roles load
    await d.waitFor(() => d.q('[data-drawer-role-picker="fast"]'), { what: 'role pickers rendered' });
    assert.equal(d.q('[data-routing-option="auto"]').disabled, true, 'routing buttons disabled until loaded');
    assert.equal(d.q('[data-routing-option="manual"]').disabled, true, 'routing buttons disabled until loaded');
    assert.equal(d.q('[data-routing-option="auto"]').getAttribute('aria-pressed'), 'false', 'no false pressed state before load');
    assert.equal(d.q('[data-drawer-role-picker="fast"]').disabled, true, 'Everyday model picker disabled until roles load');
    assert.equal(d.q('[data-drawer-role-picker="smart"]').disabled, true, 'Complex model picker disabled until roles load');

    releaseRoles();
    releaseRouting();
    await d.waitFor(() => !d.q('[data-drawer-role-picker="fast"]').disabled && !d.q('[data-routing-option="auto"]').disabled, { what: 'controls enabled once loaded' });

    // servedElsewhere excluded; sidecarProtected has NO Load/Unload button
    const fastOpts = [...d.q('[data-drawer-role-picker="fast"]').options].map((o) => o.value);
    assert.equal(fastOpts.includes('synth-remote'), false, 'servedElsewhere model excluded from pickers');
    assert.equal(d.q('[data-drawer-model-row="synth-remote"]'), null, 'servedElsewhere model excluded from per-model list');
    assert.ok(d.q('[data-drawer-model-row="synth-sidecar"]'), 'sidecarProtected row rendered');
    assert.equal(d.q('[data-drawer-model-action="synth-sidecar"]'), null, 'Load/Unload hidden for sidecarProtected model');

    // Telemetry consistency: prefers inference GPU (64%, 9.4 GiB / 16 GiB) and labels container CPU fallback "Engine CPU"
    await d.waitFor(() => d.q('[data-metric="gpu"]')?.textContent.includes('64%'), { what: 'GPU util 64% from inference GPU' });
    const vramText = d.q('[data-metric="vram"]').textContent;
    assert.match(vramText, /9\.4\s*GiB\s*\/\s*16(\.0)?\s*GiB/, `VRAM must not be inflated by non-inference GPU: ${vramText}`);
    assert.equal(d.q('[data-metric-label="cpu"]').textContent.trim(), 'Engine CPU', 'container CPU fallback labelled Engine CPU');

    // Per-model Load/Unload works without double refresh (only 1 refreshQuick via notifyModelsChanged)
    await d.settle(80);
    const routingGetsBeforeLoad = calls.routingGets;
    const fastLoadBtn = d.q('[data-drawer-model-action="synth-fast"]');
    assert.ok(fastLoadBtn, 'synth-fast has its own Load button');
    await d.click(fastLoadBtn);
    await d.waitFor(() => calls.load.length === 1, { what: 'synth-fast load posted' });
    await d.settle(120);
    assert.equal(calls.load[0].name, 'synth-fast');
    assert.equal(calls.roles.length, 0, 'loading a model must not touch auto-roles');
    assert.equal(calls.routingGets - routingGetsBeforeLoad, 1, 'mutation triggers a single refresh, never a double refresh');

    // Two honest role pickers: changing Everyday (fast) keeps Complex (smart) intact, and vice versa
    await selectValue(d, d.q('[data-drawer-role-picker="fast"]'), 'synth-smart');
    await d.waitFor(() => calls.roles.length === 1, { what: 'fast role updated' });
    assert.equal(calls.roles[0].fast, 'synth-smart');
    assert.equal(calls.roles[0].smart, 'synth-smart');
    await selectValue(d, d.q('[data-drawer-role-picker="fast"]'), 'synth-fast');
    await d.waitFor(() => calls.roles.length === 2, { what: 'fast role restored' });
    assert.equal(calls.roles[1].fast, 'synth-fast');
    assert.equal(calls.roles[1].smart, 'synth-smart', 'Complex (smart) preserved when Everyday (fast) changes');

    await selectValue(d, d.q('[data-drawer-role-picker="smart"]'), 'synth-fast');
    await d.waitFor(() => calls.roles.length === 3, { what: 'smart role updated' });
    assert.equal(calls.roles[2].smart, 'synth-fast');
    assert.equal(calls.roles[2].fast, 'synth-fast');

    // Manual routing mode displays the Manual hint pointing to the per-model Load list
    assert.equal(d.q('[data-drawer-manual-hint]'), null, 'manual hint hidden in Auto mode');
    await d.click(d.q('[data-routing-option="manual"]'));
    await d.waitFor(() => calls.routing.includes('manual') && d.q('[data-drawer-manual-hint]'), { what: 'manual hint shown' });
    assert.match(d.q('[data-drawer-manual-hint]').textContent, /loaded model/i);

    // Reasoning effort
    await d.click(d.q('[data-effort-option="high"]'));
    await d.waitFor(() => calls.effort.includes('high'), { what: 'effort updated to high' });

    // Bottom Model settings CTA closes drawer and opens the Models page in the Settings dialog
    await d.click(d.q('[data-engine-drawer-settings]'));
    await d.waitFor(() => d.w.location.hash === '#/settings/engine', { what: 'the Models page' });
    assert.equal(d.q('[data-engine-drawer]'), null, 'drawer closed after clicking Model settings');
  });
});

test('L43 D3 role guards: backfills unset fast on fresh accounts, blocks remote-machine role wipe, reverts on error, and surfaces load / modelErrorText failures', async () => {
  // 1. Fresh account with fast unset: picking Complex (smart) backfills fast so PUT /api/auto-roles succeeds
  const unsetFast = makeHandler({ admin: true, initialRoles: { fast: '', smart: 'synth-smart' } });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: unsetFast.handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-role-picker="smart"]') && !d.q('[data-drawer-role-picker="smart"]').disabled, { what: 'smart picker ready' });
    await selectValue(d, d.q('[data-drawer-role-picker="smart"]'), 'synth-fast');
    await d.waitFor(() => unsetFast.calls.roles.length === 1, { what: 'role saved with fast backfilled' });
    assert.equal(unsetFast.calls.roles[0].fast, 'synth-fast', 'unset fast backfilled');
    assert.equal(unsetFast.calls.roles[0].smart, 'synth-fast');
  });

  // 2. Remote-machine optional role (code on Box B): save blocked, picker reverts, points to Model settings
  const remoteRole = makeHandler({
    admin: true,
    initialRoles: { fast: 'synth-fast', smart: 'synth-smart', code: 'remote-coder' },
    machineModels: [{ model: 'remote-coder', roles: ['code'], machine: { name: 'Box B' } }],
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: remoteRole.handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-role-picker="fast"]') && !d.q('[data-drawer-role-picker="fast"]').disabled, { what: 'fast picker ready' });
    await selectValue(d, d.q('[data-drawer-role-picker="fast"]'), 'synth-smart');
    await d.waitFor(() => d.q('[data-engine-drawer] [role="alert"]'), { what: 'remote-machine block alert' });
    assert.match(d.q('[data-engine-drawer] [role="alert"]').textContent, /Model settings/);
    assert.equal(remoteRole.calls.roles.length, 0, 'PUT /api/auto-roles blocked so remote optional role is never wiped');
    assert.equal(d.q('[data-drawer-role-picker="fast"]').value, 'synth-fast', 'picker reverted');
  });

  // 2b. Remote-machine REQUIRED role (smart on Box B, sits in plan.unresolved): shows machine-blocked message
  const remoteRequired = makeHandler({
    admin: true,
    initialRoles: { fast: 'synth-fast', smart: 'remote-smart' },
    machineModels: [{ model: 'remote-smart', roles: ['smart'], machine: { name: 'Box B' } }],
  });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: remoteRequired.handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-role-picker="fast"]') && !d.q('[data-drawer-role-picker="fast"]').disabled, { what: 'fast picker ready' });
    await selectValue(d, d.q('[data-drawer-role-picker="fast"]'), 'synth-smart');
    await d.waitFor(() => d.q('[data-engine-drawer] [role="alert"]'), { what: 'remote required-role block alert' });
    assert.match(d.q('[data-engine-drawer] [role="alert"]').textContent, /Model settings/);
    assert.equal(remoteRequired.calls.roles.length, 0, 'PUT /api/auto-roles blocked for remote required role');
    assert.equal(d.q('[data-drawer-role-picker="fast"]').value, 'synth-fast', 'picker reverted');
  });

  // 3. Server PUT failure reverts picker + modelErrorText formats 503 engine_unavailable cleanly (never raw HTTP 503)
  const failing = makeHandler({ admin: true, failRolesPut: true, failLoadCode: 'engine_unavailable' });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: failing.handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-role-picker="smart"]') && !d.q('[data-drawer-role-picker="smart"]').disabled, { what: 'picker ready' });
    await selectValue(d, d.q('[data-drawer-role-picker="smart"]'), 'synth-fast');
    await d.waitFor(() => d.q('[data-engine-drawer] [role="alert"]'), { what: 'error alert shown on save failure' });
    assert.equal(d.q('[data-drawer-role-picker="smart"]').value, 'synth-smart', 'picker reverted to saved model on failure');

    await d.click(d.q('[data-drawer-model-action="synth-fast"]'));
    await d.waitFor(() => failing.calls.load.length === 1 && d.q('[data-engine-drawer] [role="alert"]'), { what: 'load error shown' });
    const errText = d.q('[data-engine-drawer] [role="alert"]').textContent;
    assert.doesNotMatch(errText, /raw backend trace|HTTP 503/, 'modelErrorText hides raw server errors');
  });

  // 4. Initial routing GET failure surfaces load error alert instead of staying stuck silently
  const failInit = makeHandler({ admin: true, failRoutingGet: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: failInit.handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-load-error]'), { what: 'load error alert displayed' });
    assert.equal(d.q('[data-routing-option="auto"]').disabled, true, 'routing stays disabled when load fails');
  });
});

test('L43 D3: Esc and outside-click close the drawer, and polling stops cleanly when closed with zero extra fetch on close', async () => {
  const { handler, calls } = makeHandler({ admin: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await resetCaches(d);
    const { EngineDrawer } = await d.ssr('/src/v2/surfaces/EngineDrawer.tsx');
    const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
    const { SessionContext } = await d.ssr('/src/v2/data/session.tsx');
    let setOpenRef;
    function Harness() {
      const [open, setOpen] = d.React.useState(true);
      setOpenRef = setOpen;
      const shell = {
        isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen: () => {},
        openHistory: () => {}, openSettings: () => {}, layout: { preset: 'standard', rail: [], agentRail: [], agentRecent: [] }, setLayout: () => {},
        setEngineDrawerOpen: setOpen,
      };
      return d.React.createElement(
        SessionContext.Provider,
        { value: { user: { id: 'u1', username: 'admin', role: 'admin' }, refresh: async () => {} } },
        d.React.createElement(
          ShellContext.Provider,
          { value: shell },
          d.React.createElement(EngineDrawer, { open, onOpenChange: setOpen }),
        ),
      );
    }
    await d.mount(d.React.createElement(Harness));
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'drawer open' });
    await d.settle(150);
    assert.ok(calls.stats >= 1 && calls.devices >= 1, 'polled while open');

    // Close via Escape key
    const statsBeforeClose = calls.stats;
    const devicesBeforeClose = calls.devices;
    await d.act(async () => {
      d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    await d.waitFor(() => d.q('[data-engine-drawer]') === null, { what: 'Esc closed drawer' });
    await d.settle(250);
    assert.equal(calls.stats, statsBeforeClose, 'closing drawer must not fire an extra /api/stats fetch or keep polling');
    assert.equal(calls.devices, devicesBeforeClose, 'closing drawer stops /api/engine/devices polling');

    // Reopen, then close via outside pointer interaction on dialog overlay
    await d.act(async () => { setOpenRef(true); });
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'drawer reopened' });
    await d.settle(100);
    const statsBeforeOutside = calls.stats;
    const overlay = d.q('[data-state="open"].fixed.inset-0');
    assert.ok(overlay, 'sheet overlay present for outside click');
    await d.act(async () => {
      overlay.dispatchEvent(new d.w.MouseEvent('pointerdown', { bubbles: true, cancelable: true, button: 0 }));
      overlay.dispatchEvent(new d.w.MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }));
      overlay.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
    });
    await d.waitFor(() => d.q('[data-engine-drawer]') === null, { what: 'outside click closed drawer' });
    await d.settle(200);
    assert.equal(calls.stats, statsBeforeOutside, 'outside-click close fires no extra /api/stats fetch');
  });
});

test('L43 D3 authz: non-admin member hides Load/Unload, disables reasoning effort, and sends no admin reads', async () => {
  const { handler, calls } = makeHandler({ admin: false });
  await withDom(server, { role: 'member', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'drawer open for member' });
    await d.settle(200);

    assert.equal(d.qa('[data-drawer-load-toggle]').length, 0, 'Load/Unload buttons hidden for member');
    const effortBtns = d.qa('[data-effort-option]');
    assert.equal(effortBtns.length, 3);
    assert.ok(effortBtns.every((b) => b.disabled), 'reasoning effort disabled for member');
    assert.deepEqual(calls.adminReads, [], 'no admin-only endpoints fetched for member');
  });
});

test('L43 D3/D5 phone: Engine drawer renders bottom sheet with max-h-sheet + Close button and opens from More inside Hermes', async () => {
  const { handler } = makeHandler({ admin: true });
  await withDom(server, { role: 'admin', hash: '#/workspace/hermes', handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
    await mountShell(d);
    await d.waitFor(() => d.q('button[data-phone-tab="more"]'), { what: 'phone More tab' });
    await d.click(d.q('button[data-phone-tab="more"]'));
    await d.waitFor(() => d.q('[data-more-engine]'), { what: 'Engine item in More sheet' });
    await d.click(d.q('[data-more-engine]'));
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'phone Engine bottom sheet opened inside Hermes' });
    assert.equal(d.w.location.hash, '#/workspace/hermes', 'stays in Hermes on phone without navigating away');

    const content = d.q('[data-engine-drawer]').closest('[role="dialog"]');
    assert.ok(content && content.className.includes('max-h-sheet'), 'phone drawer uses max-h-sheet');
    const closeBtn = d.q('[data-engine-drawer-close]');
    assert.ok(closeBtn, 'visible Close button present on mobile');
    await d.click(closeBtn);
    await d.waitFor(() => d.q('[data-engine-drawer]') === null, { what: 'mobile Close button closed drawer' });
  });
});

test('L43 D5: Hermes/n8n auto-collapses sidebar, restores expanded pref, and preserves saved railCollapsed=true across workspace switches', async () => {
  const { handler } = makeHandler({ admin: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-workspace="hermes"]'), { what: 'Hermes workspace button' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), false, 'sidebar expanded in Noevia');
    await d.click(d.q('[data-workspace="hermes"]'));
    await d.waitFor(() => d.q('[data-workspace-frame="hermes"]'), { what: 'Hermes frame mounted' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), true, 'sidebar collapsed in Hermes');
    assert.ok(d.q('[data-engine-entry] button'), 'Engine pill reachable inside Hermes');
    await d.click(d.q('[data-workspace="noevia"]'));
    await d.waitFor(() => d.q('[data-workspace-frame="hermes"]') === null, { what: 'returned to Noevia' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), false, 'sidebar restored expanded in Noevia');
  });

  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    d.w.localStorage.setItem('noevia.v2.railCollapsed', JSON.stringify(true));
    await mountShell(d);
    await d.waitFor(() => d.q('[data-workspace="hermes"]'), { what: 'Hermes workspace button' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), true, 'saved collapsed rail honored in Noevia');
    await d.click(d.q('[data-workspace="hermes"]'));
    await d.waitFor(() => d.q('[data-workspace-frame="hermes"]'), { what: 'Hermes frame mounted' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), true, 'sidebar collapsed in Hermes');
    await d.click(d.q('[data-workspace="noevia"]'));
    await d.waitFor(() => d.q('[data-workspace-frame="hermes"]') === null, { what: 'returned to Noevia' });
    assert.equal(d.q('nav.side').classList.contains('collapsed'), true, 'saved railCollapsed=true preserved on return to Noevia');
  });
});

test('#4010: drawer wires VRAM (stats.vramGb + device total), Context, Model storage, honest total-only fallback, and unified "Models" title', async () => {
  // 1. Measured stats.vramGb + device memTotalBytes (memUsedBytes=null), loaded model with sizeGB + maxContext
  const baseHandler = makeHandler({ admin: false }).handler;
  const measuredHandler = (rel, method, body) => {
    const p = rel.split('?')[0];
    if (p === '/api/stats') {
      return {
        up: true, tokensPerSecond: 38.4, timeToFirstToken: 0.4, requestCount: 4,
        cpuPercent: 18, gpuPercent: 48, vramGb: 14.5, memoryGb: 10.2,
        inputTokens: null, outputTokens: null,
      };
    }
    if (p === '/api/engine/devices') {
      return {
        measuredAt: new Date().toISOString(),
        machines: [{
          machineId: 'engine', name: 'Engine', kind: 'engine', source: 'agent', reason: null, windowMs: 1000,
          devices: [
            { id: 'gpu0', kind: 'gpu', name: null, memUsedBytes: null, memTotalBytes: 16 * GIB, inference: true, utilPct: 48 },
            { id: 'gpu1', kind: 'gpu', name: null, memUsedBytes: null, memTotalBytes: 16 * GIB, inference: true, utilPct: 36 },
            { id: 'cpu', kind: 'cpu', name: null, memUsedBytes: null, memTotalBytes: null, inference: false, utilPct: 18 },
          ],
        }],
        activity: [],
      };
    }
    return baseHandler(rel, method, body);
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler: measuredHandler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'drawer open' });
    await d.waitFor(() => /14\.5\s*GiB\s*\/\s*32(\.0)?\s*GiB/.test(d.q('[data-metric="vram"]')?.textContent || ''), { what: 'VRAM used / total rendered' });
    assert.equal(d.q('[data-engine-drawer-title]').textContent.trim(), 'Models', 'drawer title unified with Models pill');
    assert.match(d.q('[data-metric="context"]').textContent, /131K\s*max/, 'Context shows loaded model maxContext');
    assert.match(d.q('[data-metric="storage"]').textContent, /16\.5\s*GB\s*loaded/, 'Model storage shows resident models size (14.5 + 2.0)');
  });

  // 2. Honest fallback when VRAM usage is null (memUsedBytes=null & stats.vramGb=null) while total GPU VRAM is measured
  const totalOnlyHandler = (rel, method, body) => {
    if (rel.split('?')[0] === '/api/stats') {
      return {
        up: true, tokensPerSecond: null, timeToFirstToken: null, requestCount: 0,
        cpuPercent: 5, gpuPercent: 12, vramGb: null, memoryGb: 4.1,
        inputTokens: null, outputTokens: null,
      };
    }
    return measuredHandler(rel, method, body);
  };
  await withDom(server, { role: 'member', hash: '#/chat', handler: totalOnlyHandler }, async (d) => {
    await mountShell(d);
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => /Not measured.*32(\.0)?\s*GiB/i.test(d.q('[data-metric="vram"]')?.textContent || ''), { what: 'honest Not measured + total VRAM' });
  });
});
