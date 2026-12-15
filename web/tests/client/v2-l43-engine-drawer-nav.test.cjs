'use strict';
// L43 PR 1 verification (Directives 1, 2, 3, 5 + T2 review regressions):
// - D1: single top mode row (Agents | Chat | Diary | Make), no duplicate second mode bar.
// - D2: sidebar header waveform toggle removed; top-right Engine pill is the sole Engine entry.
// - D3: Engine pill opens right-side drawer (bottom sheet with max-h-sheet + Close button on phone)
//       without navigating away; polling stops when closed with zero extra fetch on close;
//       telemetry prefers inference GPUs, pairs VRAM used/total cleanly, and labels container CPU
//       fallback "Engine CPU"; default model picker updates ONLY smart (never overwrites fast),
//       filters servedElsewhere, disables until roles load, reverts on failure; per-model
//       Load/Unload list works independently; member role gates admin actions & admin fetches;
//       Esc & outside-click close; bottom CTA navigates to #/engine.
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
  failRolesPut = false,
  rolesGate = null,
  devicesCpu = null,
  includeOtherGpu = true,
} = {}) {
  let routing = 'auto';
  let effort = 'default';
  let roles = { fast: 'synth-fast', smart: 'synth-smart' };
  const models = [
    { name: 'synth-smart', kind: 'chat', labels: [], loaded: true, sizeGB: 14.5, maxContext: 131072 },
    { name: 'synth-fast', kind: 'chat', labels: [], loaded: false, sizeGB: 4.8, maxContext: 65536 },
    { name: 'synth-remote', kind: 'chat', labels: [], loaded: true, servedElsewhere: true, sizeGB: 32.0, maxContext: 65536 },
  ];
  const calls = { routing: [], roles: [], effort: [], load: [], unload: [], stats: 0, devices: 0, adminReads: [] };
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
      const reply = { configured: true, roles };
      if (rolesGate) return rolesGate.then(() => reply);
      return reply;
    }
    if (p === '/api/auto-roles' && method === 'PUT') {
      calls.roles.push(body);
      if (failRolesPut) return json({ error: 'Role rejected' }, 400);
      roles = { ...roles, ...body };
      return { configured: true, roles };
    }
    if (p === '/api/routing-default' && method === 'GET') return { routing };
    if (p === '/api/routing-default' && method === 'PUT') { routing = body.routing; calls.routing.push(routing); return { routing }; }
    if (p === '/api/reasoning-settings' && method === 'GET') return { default: effort, admin };
    if (p === '/api/reasoning-settings' && method === 'PUT') { effort = body.default; calls.effort.push(effort); return { default: effort, admin }; }
    if (p === '/api/models/load' && method === 'POST') {
      calls.load.push(body);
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

test('L43 D1/D2/D3: single mode row with Make, no waveform icon, consistent telemetry, smart-only picker, per-model Load/Unload, and revert on error', async () => {
  let releaseRoles;
  const rolesGate = new Promise((r) => { releaseRoles = r; });
  const { handler, calls } = makeHandler({ admin: true, rolesGate, devicesCpu: null, includeOtherGpu: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('.mode-switch button'), { what: 'mode switch' });

    // D1: No duplicate simple bar; Make is in the single top mode row
    assert.equal(d.q('[data-simple-bar]'), null, 'no duplicate second mode bar');
    const modeBtns = d.qa('.mode-switch button').map((b) => b.textContent.trim());
    assert.deepEqual(modeBtns, ['Agents', 'Chat', 'Diary', 'Make'], 'single top mode row includes Make');

    // D2: No sidebar waveform icon; top-right Engine pill is sole Engine entry
    assert.equal(d.q('[data-live-panel-toggle]'), null, 'sidebar waveform icon removed');
    const engineBtn = d.q('[data-engine-entry] button');
    assert.ok(engineBtn, 'top-right Engine pill present');

    // D3: Click Engine pill -> opens drawer over #/chat without navigating away
    await d.click(engineBtn);
    await d.waitFor(() => d.q('[data-engine-drawer]'), { what: 'Engine drawer opened' });
    assert.equal(d.w.location.hash, '#/chat', 'opening drawer stays on current page');

    // Picker is disabled until /api/auto-roles resolves
    await d.waitFor(() => d.q('[data-drawer-model-picker]'), { what: 'model picker rendered' });
    const picker = d.q('[data-drawer-model-picker]');
    assert.equal(picker.disabled, true, 'model picker disabled until roles load');
    releaseRoles();
    await d.waitFor(() => !d.q('[data-drawer-model-picker]').disabled, { what: 'model picker enabled once roles load' });

    // servedElsewhere models are excluded from picker and per-model list
    const optionVals = [...d.q('[data-drawer-model-picker]').options].map((o) => o.value);
    assert.ok(optionVals.includes('synth-smart') && optionVals.includes('synth-fast'));
    assert.equal(optionVals.includes('synth-remote'), false, 'servedElsewhere model excluded from picker');
    assert.equal(d.q('[data-drawer-model-row="synth-remote"]'), null, 'servedElsewhere model excluded from per-model list');

    // Telemetry consistency: prefers inference GPU (64%, 9.4 GiB / 16 GiB, NOT inflated by igpu0 16 GiB),
    // and labels container CPU fallback "Engine CPU" instead of contradicting EngineAnimation's Processor.
    await d.waitFor(() => d.q('[data-metric="gpu"]')?.textContent.includes('64%'), { what: 'GPU util 64% from inference GPU' });
    const vramText = d.q('[data-metric="vram"]').textContent;
    assert.match(vramText, /9\.4\s*GiB\s*\/\s*16(\.0)?\s*GiB/, `VRAM must not be inflated by non-inference GPU: ${vramText}`);
    assert.equal(d.q('[data-metric-label="cpu"]').textContent.trim(), 'Engine CPU', 'container CPU fallback labelled Engine CPU');
    assert.match(d.q('[data-metric="cpu"]').textContent, /18%/);

    // Per-model Load/Unload works independently on a non-default model without calling /api/auto-roles
    const fastLoadBtn = d.q('[data-drawer-model-action="synth-fast"]');
    assert.ok(fastLoadBtn, 'synth-fast has its own Load button');
    assert.equal(fastLoadBtn.getAttribute('data-drawer-load-toggle'), 'load');
    await d.click(fastLoadBtn);
    await d.waitFor(() => calls.load.length === 1, { what: 'synth-fast load posted' });
    assert.equal(calls.load[0].name, 'synth-fast');
    assert.equal(calls.roles.length, 0, 'loading a model must not touch auto-roles');

    // Default model picker changes ONLY smart, never overwriting fast
    await selectValue(d, d.q('[data-drawer-model-picker]'), 'synth-fast');
    await d.waitFor(() => calls.roles.length === 1, { what: 'smart role updated' });
    assert.equal(calls.roles[0].smart, 'synth-fast', 'smart updated to selected default');
    assert.equal(calls.roles[0].fast, 'synth-fast', 'existing fast kept intact');
    // Switch smart back to synth-smart and verify fast stays synth-fast
    await selectValue(d, d.q('[data-drawer-model-picker]'), 'synth-smart');
    await d.waitFor(() => calls.roles.length === 2, { what: 'smart switched back' });
    assert.equal(calls.roles[1].smart, 'synth-smart');
    assert.equal(calls.roles[1].fast, 'synth-fast', 'fast role must NOT be overwritten when smart changes');

    // Routing toggle labeled Manual (not Pin) and calls PUT /api/routing-default
    const manualBtn = d.q('[data-routing-option="manual"]');
    assert.equal(manualBtn.textContent.trim(), 'Manual');
    await d.click(manualBtn);
    await d.waitFor(() => calls.routing.includes('manual'), { what: 'routing updated to manual' });

    // Reasoning effort
    await d.click(d.q('[data-effort-option="high"]'));
    await d.waitFor(() => calls.effort.includes('high'), { what: 'effort updated to high' });

    // Bottom Model settings CTA closes drawer and opens #/engine
    await d.click(d.q('[data-engine-drawer-settings]'));
    await d.waitFor(() => d.w.location.hash === '#/engine', { what: 'navigated to #/engine' });
    assert.equal(d.q('[data-engine-drawer]'), null, 'drawer closed after clicking Model settings');
  });

  // Failure path: picker reverts to saved value and displays alert
  const failing = makeHandler({ admin: true, failRolesPut: true });
  await withDom(server, { role: 'admin', hash: '#/chat', handler: failing.handler }, async (d) => {
    await mountShell(d);
    await d.waitFor(() => d.q('[data-engine-entry] button'), { what: 'Engine pill' });
    await d.click(d.q('[data-engine-entry] button'));
    await d.waitFor(() => d.q('[data-drawer-model-picker]') && !d.q('[data-drawer-model-picker]').disabled, { what: 'picker ready' });
    assert.equal(d.q('[data-drawer-model-picker]').value, 'synth-smart');
    await selectValue(d, d.q('[data-drawer-model-picker]'), 'synth-fast');
    await d.waitFor(() => d.q('[data-engine-drawer] [role="alert"]'), { what: 'error alert shown on save failure' });
    assert.equal(d.q('[data-drawer-model-picker]').value, 'synth-smart', 'picker reverted to saved model on failure');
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
    await d.waitFor(() => d.q('[data-engine-entry] button'), { what: 'Engine pill' });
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
  // Case A: default expanded -> Hermes collapses -> Noevia restores expanded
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

  // Case B: saved railCollapsed=true survives Hermes -> Noevia round trip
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
