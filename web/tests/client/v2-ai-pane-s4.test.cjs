'use strict';
// S4 AI pane (plan 2026-12-02-single-pane-models-providers §2.3, §2.4, A6, S4): the Noevia engine's Status block shows the engine's health, read from
// GET /api/engine/devices behind the `engineView` switch: one row per graphics card (memory bar, power, busy) with the cards that run models apart from the
// others, RAM, the loaded models, the machine named by the server (never "This machine"), and the automatic memory budget in words. A figure not measured says
// "Not measured yet" (never a dash or a zero). A member sees the same health with no address and no budget. Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const DRIVERS = { drivers: [
  { id: 'noevia-engine', label: 'Noevia engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false },
  { id: 'openai-compatible', label: 'OpenAI-compatible address', icon: 'server', featured: true, defaultBaseUrl: null, defaultPort: 8000, fields: [], keyRequired: false },
] };
const MACHINES = {
  machines: [
    { id: 'web', builtIn: true, kind: 'server', name: 'Apphost', address: '127.0.0.1', services: [] },
    { id: 'modelhost', engineHost: true, roles: ['engine'], name: 'MODELHOST', address: 'http://10.250.0.133:18000', services: [] },
  ],
  services: [], health: { machines: { web: 'up', modelhost: 'up' } },
};
const GPU_A = { id: 'gpu0', kind: 'gpu', name: 'Synth card A', inference: true, memTotalBytes: 16 * GIB, memUsedBytes: 9 * GIB, utilPct: 63, powerW: 41, tempC: 58 };
const GPU_B = { id: 'gpu1', kind: 'gpu', name: 'Synth card B', inference: false, memTotalBytes: 16 * GIB, memUsedBytes: 0.4 * GIB, utilPct: 2, powerW: null, tempC: 40 };
const RAM = { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 64 * GIB, memUsedBytes: 22 * GIB };
const reduced = (d) => ({ id: d.id, kind: d.kind, name: d.name, memTotalBytes: d.memTotalBytes, memUsedBytes: d.memUsedBytes, sharesMemoryWith: null, inference: d.inference });
const devicesAnswer = (member) => ({ measuredAt: new Date().toISOString(), machines: [
  { machineId: 'server', name: 'Web host', kind: 'server', source: 'local', reason: null, devices: [{ id: 'igpu0', kind: 'igpu', name: 'Synth web graphics', memTotalBytes: 8 * GIB, memUsedBytes: GIB }] },
  { machineId: 'modelhost', name: 'MODELHOST', kind: 'engine', source: 'agent', reason: null, devices: member ? [GPU_A, GPU_B, RAM].map(reduced) : [GPU_A, GPU_B, RAM] },
] });
const BUDGET = { budgetGib: 24, source: 'deployment', defaultGib: 24, minGib: 4, maxGib: 96, auto: { gib: 71.8, vramGib: 31.8, ramTotalGib: 61.5, reserveGib: 8, otherServicesGib: 10.5, engineLimitGib: 40 } };
const INSTALLED = [
  { name: 'synth-chat-26b', sizeGB: 17, loaded: true, labels: [], maxContext: 131072, suggested: false },
  { name: 'synth-sleepy-4b', sizeGB: 3, loaded: true, status: 'sleeping', labels: [], maxContext: 8192, suggested: false },
  { name: 'synth-cold-8b', sizeGB: 5, loaded: false, labels: [], maxContext: 8192, suggested: false },
];

function fixture({ role = 'admin', engineView = true, devices = 'full', budget = BUDGET } = {}) {
  const member = role !== 'admin';
  const providers = [
    { id: 'p-engine', label: 'Primary engine', baseUrl: 'http://10.250.0.133:18000/v1', isDefault: true, driver: 'noevia-engine', machineId: 'modelhost', enabled: true },
    { id: 'p-lan', label: 'LAN engine', baseUrl: 'http://10.0.0.42:8888/v1', driver: 'openai-compatible', machineId: 'modelhost', enabled: true },
  ];
  return (rel, method) => {
    const p = rel.split('?')[0];
    if (p === '/api/features') return { flags: { aiPane: true, aiProviders: true, engineView } };
    if (p === '/api/providers' && method === 'GET') return { providers };
    if (p === '/api/providers/drivers') return DRIVERS;
    if (p === '/api/providers/status') return { providers: [{ id: 'p-engine', status: 'ready', checkedAt: Date.now(), models: [{ id: 'synth-chat-26b', kind: 'chat' }] }, { id: 'p-lan', status: 'ready', checkedAt: Date.now(), models: [] }] };
    if (p === '/api/models/machines') return member ? json({ error: 'Administrator access is required.' }, 403) : MACHINES;
    if (p === '/api/models/installed') return INSTALLED;
    if (p === '/api/models/inference-budget') return member ? json({ error: 'Administrator access is required.' }, 403) : budget;
    if (p === '/api/engine/devices' && engineView) return devices === 'missing' ? undefined : devicesAnswer(member);
    return undefined;
  };
}

async function open(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
  const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
  await d.mount(d.React.createElement(TooltipProvider, null, d.React.createElement(AiSurface)));
  await d.waitFor(() => d.q('[data-provider-row]') && d.q('[data-provider-detail] h3'), { what: 'detail pane' });
}
/** Waits for the engine health block, which appears only once the devices answer is in (it is not on main at all). Returns whether it came. */
const health = (d) => d.waitFor(() => d.q('[data-engine-health]'), { what: 'engine health block' }).then(() => true, () => false);
const textOf = (el) => (el ? el.textContent.replace(/\s+/g, ' ').trim() : '');

test('pure: the engine machine is the provider\'s own, never the web host; cards split by `inference`; the budget is read only when its figures agree', async () => {
  await withDom(server, { role: 'admin', handler: () => undefined }, async (d) => {
    const { parseDevices } = await d.ssr('/src/v2/data/engine-devices-parse.ts');
    const { engineMachine, engineGpus, engineRam, autoBudget } = await d.ssr('/src/v2/data/engine-health.ts');
    const reading = parseDevices(devicesAnswer(false));
    assert.equal(engineMachine(reading, 'modelhost')?.id, 'modelhost');
    assert.equal(engineMachine(reading, 'server'), null, 'the web host is never the engine');
    assert.equal(engineMachine(reading, null)?.id, 'modelhost', 'the only engine machine with readings');
    assert.equal(engineMachine(null, 'modelhost'), null);
    const m = engineMachine(reading, 'modelhost');
    const gpus = engineGpus(m);
    assert.equal(gpus.marked, true);
    assert.deepEqual(gpus.inference.map((g) => g.id), ['gpu0']);
    assert.deepEqual(gpus.other.map((g) => g.id), ['gpu1']);
    assert.equal(engineRam(m)?.id, 'ram');
    const unmarked = parseDevices({ machines: [{ machineId: 'e', kind: 'engine', devices: [{ id: 'g0', kind: 'gpu', name: 'Synth card' }, { id: 'g1', kind: 'gpu' }] }] });
    const u = engineGpus(unmarked.machines[0]);
    assert.equal(u.marked, false, 'nothing is marked when the server does not say');
    assert.deepEqual(u.inference.map((g) => g.id), ['g0', 'g1']);
    assert.deepEqual(autoBudget(BUDGET), { gib: 71.8, vramGib: 31.8, ramGib: 40 });
    assert.equal(autoBudget({ budgetGib: 24 }), null, 'no auto figure: no line');
    assert.equal(autoBudget({ auto: null }), null);
    assert.equal(autoBudget({ auto: { gib: 10, vramGib: 12 } }), null, 'VRAM above the total cannot be right');
    assert.equal(autoBudget({ auto: { ...BUDGET.auto, gib: 90 } }), null, 'figures that disagree with the formula are not shown');
    assert.deepEqual(autoBudget({ auto: { gib: 50, vramGib: 32 } }), { gib: 50, vramGib: 32, ramGib: 18 }, 'only the total and VRAM: RAM is the rest');
  });
});

test('admin: the engine Status block names MODELHOST and shows each card (bar, power, busy) with the model cards apart, RAM, loaded models and the budget line', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture() }, async (d) => {
    await open(d);
    assert.equal(await health(d), true, 'the engine Status block shows the engine health');
    const block = d.q('[data-engine-health]');
    assert.equal(textOf(block.querySelector('[data-engine-machine]')), 'On MODELHOST');
    const models = block.querySelector('[data-engine-part="gpus"]');
    assert.match(textOf(models.querySelector('h5')), /^Graphics cards that run models$/);
    const a = models.querySelector('[data-engine-gpu="gpu0"]');
    assert.equal(a !== null, true, 'the model card is in the models part');
    assert.equal(a.getAttribute('data-gpu-role'), 'inference');
    assert.match(textOf(a), /Synth card A/);
    assert.match(textOf(a), /9 GiB of 16 GiB/);
    assert.equal(a.querySelector('[role="meter"]')?.getAttribute('aria-valuenow'), '56');
    assert.match(textOf(a.querySelector('[data-gauge="power"]')), /Power 41 W/);
    assert.match(textOf(a.querySelector('[data-gauge="util"]')), /Busy 63\s?%/);
    const other = block.querySelector('[data-engine-part="other-gpus"]');
    assert.equal(other !== null, true, 'the other card has its own part');
    assert.equal(textOf(other.querySelector('h5')), 'Other graphics cards');
    const b = other.querySelector('[data-engine-gpu="gpu1"]');
    // AI pane polish: one unit on every memory line (not 410 MiB under 9 GiB).
    assert.match(textOf(b), /0\.4 GiB of 16 GiB/);
    assert.equal(b.getAttribute('data-gpu-role'), 'other');
    assert.equal(textOf(b.querySelector('[data-gauge="power"]')), 'Power Not measured yet', 'a null figure is said in words');
    assert.equal(textOf(block.querySelector('[data-engine-part="ram"] h5')), 'RAM');
    assert.match(textOf(block.querySelector('[data-engine-part="ram"]')), /22 GiB of 64 GiB/);
    assert.equal(textOf(block.querySelector('[data-engine-part="loaded"] ul')), 'synth-chat-26b', 'only models holding their weights now');
    assert.equal(textOf(block.querySelector('[data-engine-budget]')), 'Memory for models: 71.8 GiB (VRAM 31.8 GiB + RAM 40 GiB)');
    assert.doesNotMatch(textOf(block), /—|This machine|This server|Web host|Synth web graphics|10\.250/, 'no dash, no web host readings, no address');
  });
});

test('devices route missing (404): the block says "Not measured yet" for the cards and RAM, and no budget line without the automatic figure', async () => {
  const { auto, ...plain } = BUDGET; // eslint-disable-line no-unused-vars
  const requests = [];
  const handler = fixture({ devices: 'missing', budget: plain });
  await withDom(server, { role: 'admin', hash: '#/ai', handler: (rel, m, b, all) => { requests.push(rel.split('?')[0]); return handler(rel, m, b, all); } }, async (d) => {
    await open(d);
    assert.equal(await health(d), true, 'the block still shows, degraded');
    const block = d.q('[data-engine-health]');
    assert.equal(textOf(block.querySelector('[data-engine-part="gpus"] h5')), 'Graphics cards');
    assert.equal(textOf(block.querySelector('[data-engine-part="gpus"] [data-not-measured]')), 'Not measured yet');
    assert.equal(textOf(block.querySelector('[data-engine-part="ram"] [data-not-measured]')), 'Not measured yet');
    assert.equal(block.querySelector('[data-engine-budget]') !== null, false);
    assert.equal(textOf(block.querySelector('[data-engine-machine]')), 'On MODELHOST', 'the registry name still names it');
    await d.settle();
    assert.equal(requests.filter((p) => p === '/api/engine/devices').length, 1, 'a 404 is asked once, not polled');
  });
});

test('member: the same health with no address, no budget line and no budget request; gauges the reduced answer leaves out are not drawn', async () => {
  const requests = [];
  const handler = fixture({ role: 'member' });
  await withDom(server, { role: 'member', hash: '#/ai', handler: (rel, m, b, all) => { requests.push(rel.split('?')[0]); return handler(rel, m, b, all); } }, async (d) => {
    await open(d);
    assert.equal(await health(d), true, 'a member sees the engine health');
    const block = d.q('[data-engine-health]');
    assert.equal(textOf(block.querySelector('[data-engine-machine]')), 'On MODELHOST', 'named from the devices answer (a member has no machines list)');
    assert.match(textOf(block.querySelector('[data-engine-gpu="gpu0"]')), /9 GiB of 16 GiB/);
    assert.equal(block.querySelector('[data-gauge]') !== null, false, 'no power or busy gauges in the reduced answer');
    assert.equal(block.querySelector('[data-engine-part="other-gpus"]') !== null, true, 'the cards are still split');
    assert.equal(block.querySelector('[data-engine-budget]') !== null, false);
    assert.doesNotMatch(textOf(d.q('[data-provider-detail]')), /10\.250|http:\/\//, 'no address anywhere in the pane');
    assert.equal(requests.includes('/api/models/inference-budget'), false, 'a member never asks for the budget');
  });
});

test('engineView off: no health block and no devices request; a provider that is not the engine has none either', async () => {
  const requests = [];
  const handler = fixture({ engineView: false });
  await withDom(server, { role: 'admin', hash: '#/ai', handler: (rel, m, b, all) => { requests.push(rel.split('?')[0]); return handler(rel, m, b, all); } }, async (d) => {
    await open(d);
    await d.settle();
    assert.equal(d.q('[data-engine-health]') !== null, false);
    assert.equal(requests.includes('/api/engine/devices'), false);
  });
  await withDom(server, { role: 'admin', hash: '#/ai', handler: fixture() }, async (d) => {
    await open(d);
    assert.equal(await health(d), true);
    await d.click(d.q('[data-provider-row="p-lan"]'));
    await d.waitFor(() => d.q('[data-provider-title]')?.textContent === 'LAN engine', { what: 'LAN row' });
    assert.equal(d.q('[data-engine-health]') !== null, false, 'only the Noevia engine carries engine health');
  });
});
