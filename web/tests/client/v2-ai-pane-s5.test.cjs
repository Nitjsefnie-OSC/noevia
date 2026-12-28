'use strict';
// S5 AI pane "Get a model with fit" (plan 2026-12-02-single-pane-models-providers §2.3, §5 S5, A1, A3, A4, A5, A7), behind aiPane + modelCatalog: the Models tab
// lives inside #/ai ("On MODELHOST" | "Available"), the hub search goes through the server, each quant shows its size, what is left to download and a Fits / Tight /
// Too big badge with the reason worked out from MODELHOST's own cards and RAM (never the web host), or says the fit is unknown. A download starts only from the
// approve dialog; the global tray shows real bytes (no percent, no time left), an indeterminate bar for an unknown size, Cancel, and the auto-tune queued after
// a download with what the model card said and a Start button (nothing starts by itself). Members see the installed models only. Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const MACHINES = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: '127.0.0.1', services: [] },
    { id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://10.250.0.133:18000', services: [] },
  ],
  services: [], health: { machines: { web: 'up', modelhost: 'up' } },
};
const card = (id) => ({ id, kind: 'gpu', name: `Synth card ${id}`, inference: true, memTotalBytes: 16 * GIB, memUsedBytes: GIB });
const DEVICES = { measuredAt: new Date().toISOString(), machines: [
  // The web host has a big card of its own: a fit worked out from it would be wrong.
  { machineId: 'web', name: 'Apphost', kind: 'server', source: 'local', reason: null, devices: [{ id: 'g9', kind: 'gpu', name: 'Synth web card', memTotalBytes: 200 * GIB }] },
  { machineId: 'modelhost', name: 'MODELHOST', kind: 'engine', source: 'agent', reason: null, devices: [card('gpu0'), card('gpu1'), { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 64 * GIB, memUsedBytes: 20 * GIB }] },
] };
const BUDGET = { budgetGib: 24, minGib: 4, maxGib: 96, defaultGib: 24, auto: { gib: 72, vramGib: 32 } };
const group = (quant, path, bytes) => ({ shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path, bytes }], fit: [] });
const REPOS = {
  'synthetic/Big-GGUF': [group('Q4_K_M', 'Big-Q4_K_M.gguf', 20e9), group('Q8_0', 'Big-Q8_0.gguf', 38e9), group('F16', 'Big-F16.gguf', 75e9)],
  'synthetic/Huge-GGUF': [group('Q4_K_M', 'Huge-Q4_K_M.gguf', 120e9)],
  'synthetic/Nosize-GGUF': [group('Q4_K_M', 'Nosize-Q4_K_M.gguf', 0)],
};
const INSTALLED = [{ name: 'synth-chat-8b', sizeGB: 5, loaded: false, labels: [], maxContext: 8192, suggested: false }];

function fixture({ guarded = true, skipped = [], role = 'admin', catalog = true, devices = true, jobs = [], queue = [] } = {}) {
  const member = role !== 'admin';
  return (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiPane: true, aiProviders: true, engineView: true, modelCatalog: catalog } };
    if (p === '/api/providers' && method === 'GET') return { providers: [{ id: 'p-engine', label: 'Primary engine', driver: 'noevia-engine', machineId: 'modelhost', enabled: true, isDefault: true }] };
    if (p === '/api/providers/drivers') return { drivers: [{ id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, fields: [], keyRequired: false }] };
    if (p === '/api/providers/status') return { providers: [{ id: 'p-engine', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (p === '/api/models/machines') return member ? json({ error: 'Administrator access is required.' }, 403) : MACHINES;
    if (p === '/api/models/installed') return INSTALLED;
    if (p === '/api/models/inference-budget') return member ? json({ error: 'no' }, 403) : devices ? BUDGET : { ...BUDGET, auto: undefined };
    // The server's own reading of MODELHOST, which makes the placement choice available.
    if (p === '/api/models/hardware') return devices && !member ? { supported: true, devices: [{ index: 0, vramTotalMib: 16 * 1024 }, { index: 1, vramTotalMib: 16 * 1024 }], ram: { usableForModelsMib: 40 * 1024 } } : undefined;
    if (p === '/api/engine/devices') return devices ? DEVICES : undefined;
    if (p.startsWith('/api/model-manager/') && member) return json({ error: 'Administrator access is required.' }, 403);
    if (p === '/api/model-manager/search') return { trusted: ['synthetic'], results: Object.entries(REPOS).map(([id, groups]) => ({ id, owner: 'synthetic', trusted: true, downloads: 9, options: groups.filter((g) => g.bytes > 0).map((g) => ({ path: g.files[0].path, bytes: g.bytes, quant: g.quant, fits: true })), downloaded: [] })) };
    if (p === '/api/model-manager/search/repo') { const repo = new URL(`http://x${rel}`).searchParams.get('repo'); return { repo, groups: REPOS[repo] ?? [], gated: '' }; }
    if (p === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free: 412e9 } } };
    if (p === '/api/model-manager/downloads' && method === 'GET') return { jobs };
    if (p === '/api/model-manager/downloads' && method === 'POST') return { queued: ['x'] };
    if (/^\/api\/model-manager\/downloads\/[^/]+\/cancel$/.test(p)) return { ok: true };
    if (p === '/api/models/autotune/queue') return { items: queue };
    if (p === '/api/models/autotune/untuned') return { models: [], skipped, ...(guarded ? { skipsHandTuned: true } : {}) };
    if (/^\/api\/models\/autotune\/queue\/[^/]+\/start$/.test(p)) return { ok: true };
    if (p === '/api/models/auto-roles') return { roles: {} };
    return undefined;
  };
}
const textOf = (el) => (el ? el.textContent.replace(/\s+/g, ' ').trim() : '');
const posts = (d, re) => d.requests.filter((r) => r.method === 'POST' && re.test(r.url));

async function openAi(d, hash) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  if (hash) d.w.location.hash = hash;
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
  await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
  await d.waitFor(() => d.q('[data-ai-tab="models"]'), { what: 'AI pane tabs' });
}
/** The Models tab inside the AI pane, which is not on main (there the tab leaves for #/engine). Returns whether it came. */
const modelsTab = (d) => d.waitFor(() => d.q('[data-ai-models]'), { what: 'models tab', timeout: 4000 }).then(() => true, () => false);

async function searchAvailable(d) {
  await d.click(d.q('[data-models-view="available"]'));
  await d.setValue(d.q('[data-hub-search]'), 'synthetic');
  await d.click(d.byText('button[type="submit"]', 'Search'));
  await d.waitFor(() => d.q('[data-hub-result="synthetic/Big-GGUF"]'), { what: 'search results' });
}
const expand = async (d, repo) => {
  await d.click(d.q(`[data-hub-result="${repo}"] button[aria-expanded]`));
  await d.waitFor(() => d.qa(`[data-hub-result="${repo}"] [data-quant-row]`).length > 0 || d.q(`[data-hub-result="${repo}"] li, [data-hub-result="${repo}"] p`), { what: `files of ${repo}` });
};
const row = (d, repo, quant) => d.q(`[data-hub-result="${repo}"] [data-quant-row="${quant}"]`);

test('pure: fit from the engine machine\'s cards and RAM share; unknown without a size or a reading; the fit-only switch never hides an unknown', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const { placeFit, hardwareOf, shownWhenFitOnly, remainingBytes } = await d.ssr('/src/v2/data/model-fit.ts');
    const { parseDevices } = await d.ssr('/src/v2/data/engine-devices-parse.ts');
    const { engineMachine } = await d.ssr('/src/v2/data/engine-health.ts');
    const hw = hardwareOf(engineMachine(parseDevices(DEVICES), null), { gib: 72, vramGib: 32, ramGib: 40 });
    assert.deepEqual(hw.cards, [16 * GIB, 16 * GIB], 'the two MODELHOST cards, never the web host card');
    assert.equal(hw.ramBytes, 40 * GIB);
    const all = (bytes, h = hw, verdict) => placeFit(bytes, h, 'all-gpus', verdict);
    assert.deepEqual(all(2.5e9), { verdict: 'fits', reason: 'gpu', gpus: [0] });
    assert.deepEqual(all(20e9), { verdict: 'fits', reason: 'gpu', gpus: [0, 1] });
    assert.equal(all(38e9).verdict, 'tight');
    assert.equal(all(38e9).reason, 'ramSpill');
    assert.equal(all(75e9).verdict, 'tooBig');
    assert.equal(all(75e9).reason, 'needs');
    assert.deepEqual(all(0), { verdict: 'unknown', reason: 'noSize' });
    assert.deepEqual(all(null), { verdict: 'unknown', reason: 'noSize' });
    assert.deepEqual(all(5e9, null), { verdict: 'unknown', reason: 'noReading' });
    assert.deepEqual(all(5e9, { cards: [], ramBytes: null }, 'tight'), { verdict: 'tight', reason: 'service' }, 'no reading: the service\'s own check, said as such');
    assert.equal(all(38e9, { cards: [16 * GIB, 16 * GIB], ramBytes: null }).verdict, 'tooBig', 'no RAM share known: no spill is assumed');
    assert.equal(shownWhenFitOnly({ verdict: 'unknown', reason: 'noSize' }, true), true);
    assert.equal(shownWhenFitOnly({ verdict: 'tooBig', reason: 'needs' }, true), false);
    assert.equal(shownWhenFitOnly({ verdict: 'tooBig', reason: 'needs' }, false), true);
    assert.equal(remainingBytes(20e9, true, null), 0);
    assert.equal(remainingBytes(20e9, false, 6e9), 14e9);
    assert.equal(remainingBytes(20e9, false, null), 20e9);
    assert.equal(remainingBytes(0, false, null), null);
  });
});

test('the Models tab is inside #/ai: "On MODELHOST (1)" lists the installed models, and the tab no longer leaves for the Engine page', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture() }, async (d) => {
    await openAi(d);
    await d.click(d.q('[data-ai-tab="models"]'));
    assert.equal(d.w.location.hash, '#/ai/models', 'the Models tab stays in the AI pane');
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    await d.waitFor(() => /\(1\)/.test(textOf(d.q('[data-models-view="installed"]'))), { what: 'installed count' });
    assert.equal(textOf(d.q('[data-models-view="installed"]')), 'On MODELHOST (1)');
    assert.equal(d.q('[data-ai-tab="models"]').getAttribute('aria-current'), 'page');
    await d.waitFor(() => d.text().includes('synth-chat-8b'), { what: 'installed model row' });
  });
});

test('admin: search through the server, expand a repository: each quant has its size, what is left, and a fit badge with the reason from MODELHOST', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    await searchAvailable(d);
    assert.equal(d.requests.some((r) => /^\/api\/model-manager\/search\?q=synthetic/.test(r.url)), true, 'the search goes through the server');
    assert.equal(d.q('[data-hub-result="synthetic/Huge-GGUF"]') !== null, false, 'too big for MODELHOST: hidden while "only show models that fit" is on');
    await expand(d, 'synthetic/Big-GGUF');
    const fitOf = (q) => row(d, 'synthetic/Big-GGUF', q)?.querySelector('[data-fit]')?.getAttribute('data-fit');
    const chipOf = (q) => textOf(row(d, 'synthetic/Big-GGUF', q)?.querySelector('[data-fit-chip]'));
    // One card first (the default): the second card stays free, so 20 GB spills into RAM.
    assert.equal(fitOf('Q4_K_M'), 'tight');
    assert.equal(chipOf('Q4_K_M'), 'GPU0 + 6.5 GB RAM');
    await d.click(d.q('[data-placement] input[value="all-gpus"]'));
    assert.equal(fitOf('Q4_K_M'), 'fits');
    assert.equal(chipOf('Q4_K_M'), 'Fits GPU0 + GPU1');
    assert.match(textOf(row(d, 'synthetic/Big-GGUF', 'Q4_K_M').querySelector('[data-quant-size]')), /^20\.0 GB$/);
    assert.equal(fitOf('Q8_0'), 'tight');
    assert.equal(chipOf('Q8_0'), 'GPU0 + GPU1 + 10.9 GB RAM');
    assert.equal(row(d, 'synthetic/Big-GGUF', 'F16') !== null, false, 'the quant that is too big is hidden by the switch');
    await d.click(d.q('[data-fit-only]'));
    await d.waitFor(() => row(d, 'synthetic/Big-GGUF', 'F16') && d.q('[data-hub-result="synthetic/Huge-GGUF"]'), { what: 'too-big rows after the switch' });
    assert.equal(fitOf('F16'), 'tooBig');
    assert.match(textOf(row(d, 'synthetic/Big-GGUF', 'F16').querySelector('[data-fit-why]')), /^Needs 82\.5 GB; MODELHOST has /);
    await expand(d, 'synthetic/Nosize-GGUF');
    const nosize = row(d, 'synthetic/Nosize-GGUF', 'Q4_K_M');
    assert.equal(nosize !== null, true, 'a file with no size is listed');
    assert.equal(nosize.querySelector('[data-fit]').getAttribute('data-fit'), 'unknown');
    assert.equal(textOf(nosize.querySelector('[data-fit-why]')), 'The model card has no size');
    assert.equal(nosize.querySelector('[data-quant-download]').disabled, true, 'never a download without its size');
  });
});

test('no reading for the engine machine: the fit says it is unknown for MODELHOST rather than guessing', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture({ devices: false }) }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    await searchAvailable(d);
    await expand(d, 'synthetic/Big-GGUF');
    const r = row(d, 'synthetic/Big-GGUF', 'Q4_K_M');
    assert.equal(r.querySelector('[data-fit]').getAttribute('data-fit'), 'unknown');
    assert.equal(textOf(r.querySelector('[data-fit-why]')), 'No memory reading for MODELHOST');
  });
});

test('approve before download: the dialog names the size, the fit and where it goes; nothing is queued until Download is pressed', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture() }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    await searchAvailable(d);
    await expand(d, 'synthetic/Big-GGUF');
    await d.click(row(d, 'synthetic/Big-GGUF', 'Q4_K_M').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-where]') && /\/models/.test(textOf(d.q('[data-approve-where]'))), { what: 'approve dialog' });
    const dialog = d.q('[data-approve-download]');
    assert.equal(textOf(dialog.querySelector('[data-approve-size]')), 'Size: 20.0 GB');
    assert.equal(textOf(dialog.querySelector('[data-fit-chip]')), 'GPU0 + 6.5 GB RAM');
    assert.equal(textOf(dialog.querySelector('[data-approve-where]')), 'Goes to /models on MODELHOST');
    assert.equal(posts(d, /^\/api\/model-manager\/downloads$/).length, 0, 'nothing queued before the OK');
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => d.q('[data-download-result]'), { what: 'queued notice' });
    const sent = posts(d, /^\/api\/model-manager\/downloads$/);
    assert.equal(sent.length, 1);
    assert.deepEqual(sent[0].body, { repo: 'synthetic/Big-GGUF', path: 'Big-Q4_K_M.gguf', placement: 'single-gpu', target: '' });
  });
});

async function openTray(d) {
  const { DownloadsTray } = await d.ssr('/src/v2/components/DownloadsTray.tsx');
  await d.mount(d.React.createElement(DownloadsTray));
}
const trayShown = (d) => d.waitFor(() => d.q('[data-downloads-tray]'), { what: 'downloads tray', timeout: 4000 }).then(() => true, () => false);

test('the tray reads the server on load (folded on desktop: the downloads were already running): real bytes, no percent or time left; an unknown size gets an indeterminate bar; Cancel cancels that job only', async () => {
  const jobs = [
    { id: 'j1', repo: 'synthetic/Big-GGUF', filename: 'Big-Q4_K_M.gguf', status: 'downloading', pct: 30.5, etaH: '2 min', speedH: '40 MB/s', bytes: 20e9, downloaded: 6.1e9 },
    { id: 'j2', repo: 'synthetic/Direct', filename: 'Direct-Q4.gguf', status: 'downloading', pct: 0, bytes: null, downloaded: 3.1e9 },
  ];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ jobs }) }, async (d) => {
    await openTray(d);
    assert.equal(await trayShown(d), true, 'the downloads tray shows the running downloads');
    await d.waitFor(() => textOf(d.q('[data-tray-toggle]')) === 'Downloads · 2 running', { what: 'the folded header with its count' });
    assert.equal(d.q('[data-tray-toggle]').getAttribute('aria-expanded'), 'false', 'nothing new and nothing waits for the owner: folded');
    await d.click(d.q('[data-tray-toggle]'));
    await d.waitFor(() => d.q('[data-tray-job="j2"]'), { what: 'both jobs' });
    const j1 = d.q('[data-tray-job="j1"]');
    assert.equal(textOf(j1.querySelector('[data-tray-bytes]')), '6.1 GB of 20.0 GB');
    assert.equal(/%|min/.test(textOf(d.q('[data-downloads-tray]'))), false, 'no percent and no time left');
    const j2 = d.q('[data-tray-job="j2"]');
    assert.equal(textOf(j2.querySelector('[data-tray-bytes]')), '3.1 GB so far, size unknown');
    assert.equal(j2.querySelector('[data-indeterminate]') !== null, true, 'unknown size: an indeterminate bar');
    await d.click(j1.querySelector('[data-tray-cancel]'));
    await d.waitFor(() => posts(d, /cancel$/).length > 0, { what: 'cancel request' });
    assert.deepEqual(posts(d, /cancel$/).map((r) => r.url), ['/api/model-manager/downloads/j1/cancel']);
  });
});

test('after a download: the tray shows what the model card said and the auto-tune waits for Start (it never starts by itself)', async () => {
  const queue = [{ id: 't1', model: 'Big-Q4_K_M', repo: 'synthetic/Big-GGUF', file: 'Big-Q4_K_M.gguf', state: 'waiting', card: { sampling: { temperature: 0.7, top_p: 0.95 }, kind: 'chat', chatTemplate: true, contextLength: 32768 } }];
  await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ queue }) }, async (d) => {
    await openTray(d);
    assert.equal(await trayShown(d), true, 'the downloads tray shows the queued auto-tune');
    await d.waitFor(() => d.q('[data-tray-tune="t1"]'), { what: 'queued tune' });
    const item = d.q('[data-tray-tune="t1"]');
    assert.match(textOf(item), /Auto-tune queued: waiting for your OK/);
    assert.equal(textOf(item.querySelector('[data-tune-card]')), 'Read from the model card: temperature 0.7 · top_p 0.95 · kind chat · context 32768 tokens');
    await d.settle(300);
    assert.equal(posts(d, /\/start$/).length, 0, 'nothing started on its own');
    await d.click(item.querySelector('[data-tune-start]'));
    await d.waitFor(() => posts(d, /\/start$/).length > 0, { what: 'start request' });
    assert.equal(posts(d, /\/start$/)[0].url, '/api/models/autotune/queue/t1/start');
  });
});

test('member: the Models tab shows the installed models read-only, with no Available tab, no search and no tray', async () => {
  await withDom(server, { role: 'member', hash: '#/ai/models', handler: fixture({ role: 'member', jobs: [{ id: 'j1', repo: 'r', filename: 'f.gguf', status: 'downloading', bytes: 1e9, downloaded: 1 }] }) }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    await d.waitFor(() => d.text().includes('synth-chat-8b'), { what: 'installed model row' });
    assert.equal(d.q('[data-models-view="available"]') !== null, false);
    assert.equal(d.q('[data-ai-models] [role="group"]') !== null, false, 'a member gets a plain heading, not a one-option switch');
    assert.equal(d.q('[data-hub-search]') !== null, false);
    assert.match(d.text(), /Only an administrator can get new models\./);
    await openTray(d);
    await d.settle(200);
    assert.equal(d.q('[data-downloads-tray]') !== null, false, 'no tray for a member');
    assert.equal(d.requests.some((r) => r.url.startsWith('/api/model-manager/')), false, 'a member asks the model service nothing');
  });
});

test('modelCatalog off: the installed list stays, Available and the tray are hidden', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/models', handler: fixture({ catalog: false, jobs: [{ id: 'j1', repo: 'r', filename: 'f.gguf', status: 'downloading', bytes: 1e9, downloaded: 1 }] }) }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true, 'the Models tab shows inside the AI pane');
    assert.equal(d.q('[data-models-view="available"]') !== null, false);
    await openTray(d);
    await d.settle(200);
    assert.equal(d.q('[data-downloads-tray]') !== null, false);
  });
});

test("#4035: member view never fetches /api/models/machines, and Ready count excludes failed/unservable models", async () => {
  const models = [
    { name: "synth-failed-chat", sizeGB: 4.1, loaded: false, failed: true, servable: false, chatCapable: true, kind: "chat", labels: [], maxContext: 32768, suggested: false },
    { name: "synth-ready-1", sizeGB: 5.0, loaded: false, failed: false, servable: true, chatCapable: true, kind: "chat", labels: [], maxContext: 32768, suggested: false },
    { name: "synth-ready-2", sizeGB: 6.0, loaded: false, failed: false, servable: true, chatCapable: true, kind: "chat", labels: [], maxContext: 32768, suggested: false },
  ];
  const base = fixture({ role: "member" });
  const handler = (rel, method) => (rel.split("?")[0] === "/api/models/installed" ? models : base(rel, method));
  await withDom(server, { role: "member", hash: "#/ai/models", handler }, async (d) => {
    await openAi(d);
    assert.equal(await modelsTab(d), true);
    await d.waitFor(() => d.q("[data-model=\"synth-ready-1\"]"), { what: "installed model rows" });
    await d.settle(150);

    const machinesReqs = d.requests.filter((r) => r.url === "/api/models/machines" || r.url.startsWith("/api/models/machines?"));
    assert.equal(machinesReqs.length, 0, "non-admin member must never fetch /api/models/machines");

    const chatHeading = d.q("#v2-models-chat");
    const loadedHeading = d.q("#v2-models-loaded");
    const readyHeading = d.q("#v2-models-ready");
    const failedHeading = d.q("#v2-models-failed");
    assert.match(chatHeading.textContent, /3/, "Chat models counts all 3 chat rows");
    assert.match(loadedHeading.textContent, /0/, "Loaded now is 0");
    assert.match(readyHeading.textContent, /2/, "Ready excludes failed/unservable model (2, not 3)");
    assert.ok(failedHeading, "Failed to load group is surfaced when > 0 failed models exist");
    assert.match(failedHeading.textContent, /1/, "Failed count is 1");
  });
});


for (const [name, extra] of [['a server that says nothing', { guarded: false }], ['a model the server skips', { skipped: [{ model: 'synth-new-8b', reason: 'Set up by hand' }] }]]) {
  test(`the tray and the queue never start a tune over hand-made settings: ${name}`, async () => {
    const queue = [{ id: 't1', model: 'synth-new-8b', repo: 'r', file: 'f.gguf', state: 'waiting', card: null }, { id: 't2', model: 'synth-old', repo: 'r', file: 'g.gguf', state: 'running', card: null }];
    await withDom(server, { role: 'admin', hash: '#/chat', handler: fixture({ queue, ...extra }) }, async (d) => {
      await openTray(d);
      await d.waitFor(() => d.requests.some((r) => /autotune\/untuned/.test(r.url)), { what: 'the server is asked' });
      assert.equal(await trayShown(d), true, 'the tray, for the running one');
      await d.settle(300);
      assert.equal(d.q('[data-tray-toggle]').getAttribute('aria-expanded'), 'false', 'and it does not open for something he cannot start');
      await d.click(d.q('[data-tray-toggle]'));
      await d.waitFor(() => d.q('[data-tray-tune="t2"]'), { what: 'the running tune' });
      assert.equal(d.q('[data-tray-tune="t1"]'), null, 'nothing waits for him that he may not start');
      assert.equal(d.q('[data-tune-start]'), null);
      const { startQueuedTune } = await d.ssr('/src/v2/data/model-catalog.ts');
      await assert.rejects(startQueuedTune('t1', 'synth-new-8b'));
      assert.equal(posts(d, /\/start$/).length, 0, 'and nothing was sent');
    });
  });
}
