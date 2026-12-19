'use strict';
// PR3 "Who answers what" slot editor (plan 2026-12-03-9slot-autorouter §1): nine rows, save sends only what changed with the generation, a 409
// stale_generation shows "Changed elsewhere" and never re-sends, Reset sends DELETE, the "Not used for chat yet" banner follows routingActive,
// members get a read-only list, flag off or a 404 shows nothing new, and the 10 s residency poll stops when the editor closes or the tab hides.
// Fixtures use model-a, model-b… only (no model names anywhere).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const SLOTS = ['system_one', 'retrieval', 'fast_worker', 'code_rag', 'creative', 'sota_local', 'image_gen', 'design_3d', 'cloud_frontier'];
const RES = { system_one: 'resident', retrieval: 'resident', fast_worker: 'resident', code_rag: 'resident', creative: 'on_demand', sota_local: 'on_demand', image_gen: 'job_only', design_3d: 'job_only', cloud_frontier: 'on_demand' };
const PIN = { system_one: 'npu', retrieval: 'cpu', fast_worker: 'gpu1', code_rag: 'gpu0', creative: 'gpu1', sota_local: 'both', image_gen: 'gpu1', design_3d: 'gpu1', cloud_frontier: 'cloud' };
const MODEL = { system_one: 'model-a', retrieval: 'model-embed', fast_worker: 'model-b', code_rag: 'model-c', creative: 'model-c', sota_local: 'model-a' };

function adminBody({ generation = 7, routingActive = false } = {}) {
  return {
    generation,
    routingActive,
    slots: SLOTS.map((slot) => {
      const set = !!MODEL[slot];
      return {
        slot,
        source: slot === 'code_rag' ? 'stored' : set ? 'seeded' : 'unset',
        enabled: set,
        providerId: set ? 'default' : null,
        driver: set ? 'noevia-engine' : null,
        modelId: MODEL[slot] ?? null,
        modelKnown: set ? true : null,
        policy: { residency: RES[slot], devicePin: PIN[slot], minComplexityThreshold: 0, minPromptTokens: 0, idleTtlSeconds: RES[slot] === 'resident' ? null : 600, overflowOrder: slot === 'code_rag' ? ['fast_worker'] : [], plannerDelegateSlot: null, allowUserOverride: true, maxSwapWaitMs: 20000 },
        problems: slot === 'sota_local' ? ['device_unavailable'] : [],
      };
    }),
  };
}
const memberBody = () => ({ slots: SLOTS.map((slot) => ({ slot, enabled: !!MODEL[slot], answeredBy: { kind: 'local', label: 'Engine label from data' }, modelId: MODEL[slot] ?? null, residency: RES[slot] })) });
const STATUS = {
  checkedAt: 1, slots: SLOTS.map((slot) => ({ slot, state: MODEL[slot] ? 'resident' : 'unset', lane: MODEL[slot] ? PIN[slot] : null, since: 1, lastServedAt: 1, busyWith: null })),
  devices: [{ lane: 'gpu0', label: 'GPU0 · PCIe 5 x8', loadedSlot: 'code_rag', vramUsedMiB: 1, vramCapMiB: 2, lease: null }, { lane: 'gpu1', label: 'GPU1 · PCIe 4 x4', loadedSlot: 'fast_worker', vramUsedMiB: 1, vramCapMiB: 2, lease: null }],
};
const PROVIDERS = { providers: [{ id: 'default', label: 'Local engine', baseUrl: 'http://engine.invalid/v1', isDefault: true, driver: 'noevia-engine', enabled: true }] };
// Every kind the server's provider status can carry, so the pickers are checked against the server's own kind lists (provider-slots Need::accepts).
const PSTATUS = { providers: [{ id: 'default', status: 'ready', checkedAt: 1, models: [
  { id: 'model-a', kind: 'chat' }, { id: 'model-b', kind: 'chat' }, { id: 'model-c', kind: 'chat' }, { id: 'model-v', kind: 'vision' }, { id: 'model-decide', kind: 'decision' },
  { id: 'model-embed', kind: 'embedding' }, { id: 'model-rerank', kind: 'reranker' }, { id: 'model-image', kind: 'image' }, { id: 'model-3d', kind: '3d' },
  { id: 'model-draft', kind: 'drafter' }, { id: 'model-proj', kind: 'projector' }, { id: 'model-ctl', kind: 'control' }, { id: 'model-sys', kind: 'system' },
] }] };
const DRIVERS = { drivers: [{ id: 'noevia-engine', label: 'Engine', icon: 'cpu', featured: true, defaultBaseUrl: null, defaultPort: null, fields: [], keyRequired: false }] };

function makeHandler({ flags = { aiPane: true, aiProviders: true }, slots = () => adminBody(), put, del, status = () => STATUS, providers = PROVIDERS } = {}) {
  return (rel, method, body) => {
    if (rel === '/api/features') return { flags };
    if (rel === '/api/providers' && method === 'GET') return providers;
    if (rel === '/api/providers/drivers') return DRIVERS;
    if (rel === '/api/providers/status') return PSTATUS;
    if (rel === '/api/models/machines') return { machines: [], services: [] };
    if (rel === '/api/providers/slots/status') return status();
    if (rel.startsWith('/api/providers/slots') && method === 'PUT') return put ? put(rel, body) : adminBody({ generation: 8 });
    if (rel.startsWith('/api/providers/slots') && method === 'DELETE') return del ? del(rel) : adminBody({ generation: 8 });
    if (rel === '/api/providers/slots') return slots();
    return undefined;
  };
}

async function openAiWho(d) {
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { AiSurface } = await d.ssr('/src/v2/surfaces/Ai.tsx');
  await d.mount(d.React.createElement(AiSurface));
  await d.settle(80);
}

async function choose(d, sel, value) {
  await d.act(async () => {
    Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(sel, value);
    sel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
  });
}

test('admin: #/ai/who shows nine slot rows with the server\'s placement text, plain-word problems and the "Not used for chat yet" banner', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler() }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'nine slot rows' });
    assert.deepEqual(d.qa('[data-slot-row]').map((r) => r.getAttribute('data-slot-row')), SLOTS, 'the §1.2 order');
    assert.equal(d.q('[data-ai-tab="who"]').getAttribute('aria-current'), 'page');
    assert.equal(d.q('[data-provider-detail]'), null, 'the providers list is not on the Who answers what tab');
    assert.ok(d.q('[data-slots-not-routing]'), 'routingActive false shows the banner');
    assert.match(d.q('[data-slots-not-routing]').textContent, /Not used for chat yet/);
    await d.waitFor(() => d.q('[data-slot-row="code_rag"] [data-slot-placement]'), { what: 'the placement badge' });
    assert.equal(d.q('[data-slot-row="code_rag"] [data-slot-placement]').textContent, 'GPU0 · PCIe 5 x8');
    assert.equal(d.q('[data-slot-row="fast_worker"] [data-slot-placement]').textContent, 'GPU1 · PCIe 4 x4');
    assert.equal(d.q('[data-slot-row="code_rag"] [data-slot-state]').getAttribute('data-slot-state'), 'resident');
    assert.match(d.q('[data-slot-row="sota_local"] [data-slot-unavailable]').textContent, /The engine does not offer that placement right now, so chat skips this slot/);
    assert.ok(!/device_unavailable/.test(d.text()), 'problem codes are never shown raw');
    // The model picker offers only models whose kind fits the slot (server metadata, not names).
    const models = (slot) => [...d.q(`[data-slot-model="${slot}"]`).options].map((o) => o.value).filter(Boolean);
    assert.deepEqual(models('retrieval'), ['model-embed', 'model-rerank']);
    assert.deepEqual(models('code_rag'), ['model-a', 'model-b', 'model-c', 'model-v']);
    assert.ok(d.q('[data-slot-reset="code_rag"]'), 'a stored slot can be reset');
    assert.equal(d.q('[data-slot-reset="fast_worker"]'), null, 'a seeded slot has nothing to reset');
  });
});

test('routingActive true: no "Not used for chat yet" banner', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => adminBody({ routingActive: true }) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'nine slot rows' });
    assert.equal(d.q('[data-slots-not-routing]'), null);
  });
});

test('save: PUT /api/providers/slots/{slot} carries the generation and only what changed', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler() }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="code_rag"]'), { what: 'the code row' });
    assert.equal(d.q('[data-slot-save="code_rag"]'), null, 'nothing to save before an edit');
    await choose(d, d.q('[data-slot-model="code_rag"]'), 'model-b');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'PUT'), { what: 'the PUT' });
    const puts = d.requests.filter((r) => r.method === 'PUT');
    assert.equal(puts.length, 1);
    assert.equal(puts[0].url, '/api/providers/slots/code_rag');
    assert.deepEqual(puts[0].body, { generation: 7, modelId: 'model-b' });
    await d.waitFor(() => !d.q('[data-slot-save="code_rag"]'), { what: 'the row saved' });
  });
});

let reloaded = false; // the 409 test's handler answers the newer generation only after Reload
test('409 stale_generation: "Changed elsewhere" banner, nothing re-sent or overwritten, Reload reads the latest', async () => {
  const handler = makeHandler({ put: () => json({ error: 'slots changed', code: 'stale_generation', generation: 9 }, 409), slots: () => adminBody({ generation: 9 }) });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: (rel, method, body) => (rel === '/api/providers/slots' && method === 'GET' && !reloaded ? adminBody({ generation: 7 }) : handler(rel, method, body)) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="code_rag"]'), { what: 'the code row' });
    await choose(d, d.q('[data-slot-model="code_rag"]'), 'model-a');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.q('[data-slots-stale]'), { what: 'the stale banner' });
    assert.match(d.q('[data-slots-stale]').textContent, /Changed elsewhere/);
    await d.settle(200);
    assert.equal(d.requests.filter((r) => r.method === 'PUT').length, 1, 'never retried');
    assert.equal(d.requests.filter((r) => r.method === 'DELETE').length, 0);
    assert.equal(d.q('[data-slot-model="code_rag"]').value, 'model-a', 'the edit is kept on screen, not replaced');
    assert.ok(d.q('[data-slot-save="code_rag"]').disabled, 'saving is locked until a reload');
    const gets = d.requests.filter((r) => r.url === '/api/providers/slots' && r.method === 'GET').length;
    reloaded = true;
    await d.click(d.q('[data-slots-reload]'));
    await d.waitFor(() => !d.q('[data-slots-stale]'), { what: 'the banner to clear' });
    assert.equal(d.requests.filter((r) => r.url === '/api/providers/slots' && r.method === 'GET').length, gets + 1);
    assert.equal(d.q('[data-slot-model="code_rag"]').value, 'model-c', 'the latest saved value shows');
  });
});

test('Reset sends DELETE /api/providers/slots/{slot}?generation=N', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler() }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-reset="code_rag"]'), { what: 'the reset button' });
    await d.click(d.q('[data-slot-reset="code_rag"]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'DELETE'), { what: 'the DELETE' });
    const dels = d.requests.filter((r) => r.method === 'DELETE');
    assert.deepEqual(dels.map((r) => r.url), ['/api/providers/slots/code_rag?generation=7']);
  });
});

test('a refused save says why in plain words on the row (400 device_conflict)', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ put: () => json({ error: 'conflict', code: 'device_conflict', slot: 'code_rag', field: 'policy.devicePin' }, 400) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-pin="code_rag"]'), { what: 'the pin select' });
    await choose(d, d.q('[data-slot-pin="code_rag"]'), 'gpu1');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.q('[data-slot-error="code_rag"]'), { what: 'the row error' });
    assert.match(d.q('[data-slot-error="code_rag"]').textContent, /Another always-loaded slot already uses that card\./);
    assert.deepEqual(d.requests.find((r) => r.method === 'PUT').body, { generation: 7, policy: { devicePin: 'gpu1' } });
  });
});

test('W2: the pickers offer exactly the kinds the server accepts: Quick decisions takes decision models, Images only image, 3D only 3d', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler() }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="image_gen"]'), { what: 'the image row' });
    const models = (slot) => [...d.q(`[data-slot-model="${slot}"]`).options].map((o) => o.value).filter(Boolean);
    assert.deepEqual(models('system_one'), ['model-a', 'model-b', 'model-c', 'model-v', 'model-decide'], 'the default model kind (decision) is offered');
    await choose(d, d.q('[data-slot-provider="image_gen"]'), 'default');
    await choose(d, d.q('[data-slot-provider="design_3d"]'), 'default');
    assert.deepEqual(models('image_gen'), ['model-image']);
    assert.deepEqual(models('design_3d'), ['model-3d']);
    for (const slot of ['system_one', 'image_gen', 'design_3d', 'code_rag', 'retrieval']) {
      for (const never of ['model-draft', 'model-proj', 'model-ctl', 'model-sys']) assert.ok(!models(slot).includes(never), `${slot} never offers ${never}`);
    }
  });
});

test('W3: device_unavailable offers Save anyway (PUT ?force=1, same body) and a way to another lane', async () => {
  const puts = [];
  const handler = makeHandler({ put: (rel, body) => { puts.push(rel); return rel.endsWith('?force=1') ? adminBody({ generation: 8 }) : json({ error: 'the engine does not advertise this lane', code: 'device_unavailable', slot: 'system_one', field: 'policy.devicePin' }, 400); } });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="system_one"]'), { what: 'the quick decisions row' });
    await choose(d, d.q('[data-slot-model="system_one"]'), 'model-decide');
    await d.click(d.q('[data-slot-save="system_one"]'));
    await d.waitFor(() => d.q('[data-slot-unavailable="system_one"]'), { what: 'the device_unavailable choices' });
    assert.equal(d.q('[data-slot-error="system_one"]'), null, 'no separate error line for the same problem');
    assert.match(d.q('[data-slot-unavailable="system_one"]').textContent, /save anyway/i);
    // Moving to another lane: Advanced opens on the "Runs on" choice.
    assert.equal(d.q('[data-slot-row="system_one"] [data-slot-advanced]').open, false);
    await d.click(d.q('[data-slot-choose-lane="system_one"]'));
    assert.equal(d.q('[data-slot-row="system_one"] [data-slot-advanced]').open, true);
    assert.equal(d.w.document.activeElement, d.q('[data-slot-pin="system_one"]'));
    // Save anyway sends the same change with ?force=1.
    await d.click(d.q('[data-slot-force="system_one"]'));
    await d.waitFor(() => puts.length === 2, { what: 'the forced PUT' });
    const sent = d.requests.filter((r) => r.method === 'PUT');
    assert.deepEqual(sent.map((r) => r.url), ['/api/providers/slots/system_one', '/api/providers/slots/system_one?force=1']);
    assert.deepEqual(sent[1].body, sent[0].body);
    assert.deepEqual(sent[1].body, { generation: 7, modelId: 'model-decide' });
    await d.waitFor(() => !d.q('[data-slot-unavailable="system_one"]'), { what: 'the choices to go once saved' });
    assert.equal(d.q('[data-slot-error="system_one"]'), null);
  });
});

/** The regions on a row that speak for the placement problem: live regions plus the plain problem box, so a second copy of it cannot hide. */
function placementNotices(d, slot) {
  const row = d.q(`[data-slot-row="${slot}"]`);
  const regions = [...row.querySelectorAll('[role="alert"], [role="status"], [data-slot-problems], [data-slot-error]')];
  return regions.filter((el) => /placement/i.test(el.textContent));
}
const PLACEMENT_SENTENCE = 'The engine does not offer that placement right now, so chat skips this slot and uses the hand-over list instead.';

test('device_unavailable refused on save: one notice on the card, with both ways out and the sentence once', async () => {
  const body = adminBody();
  body.slots.find((r) => r.slot === 'system_one').problems = ['device_unavailable'];
  const handler = makeHandler({ slots: () => body, put: () => json({ error: 'x', code: 'device_unavailable', slot: 'system_one', field: 'policy.devicePin' }, 400) });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="system_one"]'), { what: 'the quick decisions row' });
    await choose(d, d.q('[data-slot-model="system_one"]'), 'model-decide');
    await d.click(d.q('[data-slot-save="system_one"]'));
    await d.waitFor(() => d.q('[data-slot-force="system_one"]'), { what: 'Save anyway' });
    const row = d.q('[data-slot-row="system_one"]');
    const notices = placementNotices(d, 'system_one');
    assert.equal(notices.length, 1, `one notice, not ${notices.length}`);
    assert.equal(notices[0], d.q('[data-slot-unavailable="system_one"]'));
    assert.equal(notices[0].getAttribute('role'), 'alert', 'a refused save is announced');
    assert.ok(notices[0].querySelector('[data-slot-choose-lane="system_one"]'), '"Choose where it runs" is inside the notice');
    assert.ok(notices[0].querySelector('[data-slot-force="system_one"]'), '"Save anyway" is inside the notice');
    assert.ok(notices[0].querySelector('svg'), 'the warning icon');
    assert.equal(row.textContent.split(PLACEMENT_SENTENCE).length - 1, 1, 'the sentence appears once');
    assert.equal(d.qa('[data-slot-row="system_one"] [data-slot-problem="device_unavailable"]').length, 1);
    assert.equal(d.q('[data-slot-row="system_one"] [data-slot-problems]'), null, 'no separate problem box');
    assert.equal(d.q('[data-slot-error="system_one"]'), null, 'no red error line');
    assert.ok(!/does not offer that placement\./.test(row.textContent), 'the old short error copy is gone');
  });
});

test('a stored device_unavailable problem with no refused save: one notice, "Choose where it runs" only; other problems keep their box', async () => {
  const body = adminBody();
  body.slots.find((r) => r.slot === 'sota_local').problems = ['device_unavailable', 'model_missing'];
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-row="sota_local"]'), { what: 'the sota row' });
    const notice = d.q('[data-slot-unavailable="sota_local"]');
    assert.ok(notice, 'the notice');
    assert.equal(notice.getAttribute('role'), 'status');
    assert.equal(placementNotices(d, 'sota_local').length, 1, 'one notice for the placement');
    assert.equal(d.q('[data-slot-row="sota_local"]').textContent.split(PLACEMENT_SENTENCE).length - 1, 1, 'the sentence appears once');
    assert.ok(notice.querySelector('[data-slot-choose-lane="sota_local"]'));
    assert.equal(d.q('[data-slot-force="sota_local"]'), null, 'nothing to save anyway');
    const box = d.q('[data-slot-row="sota_local"] [data-slot-problems]');
    assert.ok(box.querySelector('[data-slot-problem="model_missing"]'), 'another problem keeps its own box');
    assert.equal(box.querySelector('[data-slot-problem="device_unavailable"]'), null);
    assert.match(box.textContent, /Chat skips this until it is put right/);
    await d.click(d.q('[data-slot-choose-lane="sota_local"]'));
    assert.equal(d.q('[data-slot-row="sota_local"] [data-slot-advanced]').open, true);
    assert.equal(d.w.document.activeElement, d.q('[data-slot-pin="sota_local"]'));
  });
});

const CONFLICT_SENTENCE = 'Another slot already uses that placement, so chat skips this slot and uses the hand-over list instead.';

test('device_conflict (noevia-rs#890) on both clashing rows: one notice each with the warning icon and "Choose where it runs", never "Save anyway"', async () => {
  const body = adminBody();
  for (const slot of ['fast_worker', 'code_rag']) body.slots.find((r) => r.slot === slot).problems = ['device_conflict'];
  body.slots.find((r) => r.slot === 'code_rag').policy.devicePin = 'gpu1';
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'nine slot rows' });
    for (const slot of ['fast_worker', 'code_rag']) {
      const row = d.q(`[data-slot-row="${slot}"]`);
      const notices = placementNotices(d, slot);
      assert.equal(notices.length, 1, `${slot}: one notice, not ${notices.length}`);
      const notice = notices[0];
      assert.equal(notice, d.q(`[data-slot-conflict="${slot}"]`), `${slot}: the notice is the conflict notice`);
      assert.equal(notice.getAttribute('role'), 'status');
      assert.ok(notice.querySelector('svg'), `${slot}: the warning icon`);
      assert.equal(notice.querySelectorAll('[data-slot-problem="device_conflict"]').length, 1);
      assert.equal(row.textContent.split(CONFLICT_SENTENCE).length - 1, 1, `${slot}: the sentence appears once`);
      assert.ok(notice.querySelector(`[data-slot-choose-lane="${slot}"]`), `${slot}: "Choose where it runs" is inside the notice`);
      assert.equal(row.querySelector('[data-slot-force]'), null, `${slot}: no Save anyway`);
      assert.ok(!/Save anyway/.test(row.textContent), `${slot}: no Save anyway text`);
      assert.equal(row.querySelector('[data-slot-problems]'), null, `${slot}: no separate problem box`);
      assert.equal(row.querySelector('[data-slot-unavailable]'), null, `${slot}: not the unavailable notice`);
      assert.equal(row.querySelector('[data-slot-error]'), null, `${slot}: no red error line`);
    }
    assert.ok(!/device_conflict/.test(d.text()), 'problem codes are never shown raw');
    // device_unavailable elsewhere is unchanged (#295): its own notice, no conflict sentence.
    const sota = d.q('[data-slot-unavailable="sota_local"]');
    assert.ok(sota && !sota.hasAttribute('data-slot-conflict'));
    assert.match(sota.textContent, /does not offer that placement right now/);
    assert.ok(!sota.textContent.includes(CONFLICT_SENTENCE));
    // The action opens the placement choice and puts focus on it.
    await d.click(d.q('[data-slot-choose-lane="code_rag"]'));
    assert.equal(d.q('[data-slot-row="code_rag"] [data-slot-advanced]').open, true);
    assert.equal(d.w.document.activeElement, d.q('[data-slot-pin="code_rag"]'));
  });
});

test('device_conflict with another problem: the conflict is the one placement notice, the other problem keeps its own box', async () => {
  const body = adminBody();
  body.slots.find((r) => r.slot === 'code_rag').problems = ['model_missing', 'device_conflict'];
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-row="code_rag"]'), { what: 'the code row' });
    assert.equal(placementNotices(d, 'code_rag').length, 1, 'one placement notice');
    assert.ok(d.q('[data-slot-conflict="code_rag"] [data-slot-problem="device_conflict"]'), 'the conflict notice');
    const box = d.q('[data-slot-row="code_rag"] [data-slot-problems]');
    assert.ok(box && box.querySelector('[data-slot-problem="model_missing"]'), 'the other problem keeps its box');
    assert.equal(box.querySelector('[data-slot-problem="device_conflict"]'), null, 'the conflict is not repeated in the box');
    assert.equal(d.q('[data-slot-force="code_rag"]'), null);
  });
});

test('#3977: a personal sign-in row is never offered as a provider or as a cloud hand-over; another cloud row is, and overflow_unavailable has words', async () => {
  const providers = { providers: [...PROVIDERS.providers,
    { id: 'chatgpt-oauth', label: 'ChatGPT sign-in', kind: 'chatgpt-oauth', driver: 'chatgpt', enabled: true, external: true },
    { id: 'claude-cli', label: 'Claude (your subscription)', kind: 'claude-cli', driver: 'anthropic', enabled: true, external: true },
    { id: 'gemini-cli', label: 'Gemini (your subscription)', kind: 'gemini-cli', enabled: true, external: true },
    { id: 'cloud-key', label: 'Cloud key', baseUrl: 'https://cloud.invalid/v1', driver: 'openai', enabled: true, external: true },
  ] };
  const body = adminBody();
  Object.assign(body.slots.find((r) => r.slot === 'fast_worker'), { problems: ['overflow_unavailable'] });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body, providers }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-overflow-add="creative"]'), { what: 'the hand-over picker' });
    const values = (sel) => [...d.q(sel).options].map((o) => o.value).filter(Boolean);
    const overflow = values('[data-slot-overflow-add="creative"]');
    assert.ok(overflow.includes('cloud:cloud-key'), 'a cloud key row is offered');
    assert.ok(!overflow.includes('cloud:chatgpt-oauth'), 'the sign-in row is not offered as a hand-over');
    assert.ok(!values('[data-slot-provider="cloud_frontier"]').includes('chatgpt-oauth'), 'nor as a provider');
    assert.ok(!overflow.includes('cloud:claude-cli') && !values('[data-slot-provider="cloud_frontier"]').includes('claude-cli'), 'nor the Claude subscription');
    // The server sends the Gemini row with no driver, so the slots that take any provider are where it would show.
    const selects = d.qa('[data-slot-provider]');
    assert.ok(selects.length > 1, 'the provider lists are there');
    assert.ok(!overflow.includes('cloud:gemini-cli') && selects.every((s) => ![...s.options].some((o) => o.value === 'gemini-cli')), 'nor the Gemini subscription, in any list');
    const line = d.q('[data-slot-row="fast_worker"] [data-slot-problem="overflow_unavailable"]');
    assert.ok(line, 'the problem line');
    assert.match(line.textContent, /hand-over list can't be used here any more/);
  });
});

test('a problem code this screen does not know (or a non-text entry) reads as a general line, never a raw code or an empty line, and nothing breaks', async () => {
  const body = adminBody();
  body.slots.find((r) => r.slot === 'creative').problems = ['brand_new_problem', 42, ''];
  const errors = [];
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body }) }, async (d) => {
    d.w.addEventListener('error', (e) => errors.push(e.message));
    await openAiWho(d);
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'nine slot rows' });
    const box = d.q('[data-slot-row="creative"] [data-slot-problems]');
    assert.ok(box, 'the problem box');
    const lines = [...box.querySelectorAll('[data-slot-problem]')];
    assert.deepEqual(lines.map((l) => l.getAttribute('data-slot-problem')), ['brand_new_problem'], 'only the text code is kept');
    assert.match(lines[0].textContent, /Something about this slot needs a look/);
    assert.ok(!/brand_new_problem/.test(d.text()), 'the raw code is never shown');
    assert.equal(d.q('[data-slot-row="creative"] [data-slot-unavailable], [data-slot-row="creative"] [data-slot-conflict]'), null, 'no placement notice');
    assert.deepEqual(errors, []);
  });
});

test('provider_missing with providerId and modelId null (noevia-rs#902): one clear notice with "Choose a provider", not a never-configured slot; provider_disabled keeps its ids and box', async () => {
  const body = adminBody();
  Object.assign(body.slots.find((r) => r.slot === 'creative'), { providerId: null, driver: null, modelId: null, modelKnown: null, problems: ['provider_missing'] });
  Object.assign(body.slots.find((r) => r.slot === 'fast_worker'), { problems: ['provider_disabled'] });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => body }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'nine slot rows' });
    const row = d.q('[data-slot-row="creative"]');
    const notices = row.querySelectorAll('[data-slot-provider-missing]');
    assert.equal(notices.length, 1, 'one notice');
    assert.equal(row.querySelectorAll('[data-slot-problem="provider_missing"]').length, 1, 'the sentence once');
    assert.match(notices[0].textContent, /The provider for this slot was removed or isn't available to you\. Choose another\./);
    assert.equal(!!row.querySelector('[data-slot-problems]'), false, 'not repeated in the other-problems box');
    const choose = row.querySelector('[data-slot-choose-provider="creative"]');
    assert.ok(choose, 'the choose action');
    assert.equal(choose.textContent, 'Choose a provider');
    await d.click(choose);
    assert.ok(d.w.document.activeElement === d.q('[data-slot-provider="creative"]'), 'it moves to the provider picker');
    // provider_disabled is unchanged: ids kept, its line in the problems box, no provider-missing notice.
    const off = d.q('[data-slot-row="fast_worker"]');
    assert.equal(d.q('[data-slot-provider="fast_worker"]').value, 'default');
    assert.equal(d.q('[data-slot-model="fast_worker"]').value, 'model-b');
    assert.ok(off.querySelector('[data-slot-problems] [data-slot-problem="provider_disabled"]'));
    assert.equal(!!off.querySelector('[data-slot-provider-missing]'), false);
  });
});

test('another refused save (400 kind_mismatch) still shows its own error line and no placement notice', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ put: () => json({ error: 'x', code: 'kind_mismatch', slot: 'code_rag', field: 'modelId' }, 400) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="code_rag"]'), { what: 'the code row' });
    await choose(d, d.q('[data-slot-model="code_rag"]'), 'model-b');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.q('[data-slot-error="code_rag"]'), { what: 'the row error' });
    assert.equal(d.q('[data-slot-error="code_rag"]').getAttribute('role'), 'alert');
    assert.match(d.q('[data-slot-error="code_rag"]').textContent, /That model cannot do this kind of work\./);
    assert.equal(d.q('[data-slot-unavailable="code_rag"]'), null);
    assert.equal(d.q('[data-slot-force="code_rag"]'), null);
  });
});

test('W3: a new edit after device_unavailable takes the Save anyway choice away (it applied to the refused change only)', async () => {
  const handler = makeHandler({ put: () => json({ error: 'x', code: 'device_unavailable', slot: 'system_one', field: 'policy.devicePin' }, 400) });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="system_one"]'), { what: 'the quick decisions row' });
    await choose(d, d.q('[data-slot-model="system_one"]'), 'model-decide');
    await d.click(d.q('[data-slot-save="system_one"]'));
    await d.waitFor(() => d.q('[data-slot-force="system_one"]'), { what: 'Save anyway' });
    await choose(d, d.q('[data-slot-pin="system_one"]'), 'cpu');
    assert.equal(d.q('[data-slot-force="system_one"]'), null);
    assert.equal(d.q('[data-slot-error="system_one"]'), null);
  });
});

test('W4: invalid_body and slots_damaged have their own words; slots_damaged says Reset all restores the defaults', async () => {
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ put: () => json({ error: 'unknown field', code: 'invalid_body', slot: 'code_rag', field: 'x' }, 400) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="code_rag"]'), { what: 'the code row' });
    await choose(d, d.q('[data-slot-model="code_rag"]'), 'model-b');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.q('[data-slot-error="code_rag"]'), { what: 'the row error' });
    assert.match(d.q('[data-slot-error="code_rag"]').textContent, /The server could not read that change\./);
    assert.ok(!/unknown field/.test(d.text()), 'the server text is not shown raw');
  });
  // A save that meets a damaged file: the whole editor turns into the damaged notice.
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ put: () => json({ error: 'provider-slots.json is damaged; nothing was changed.', code: 'slots_damaged' }, 500) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slot-model="code_rag"]'), { what: 'the code row' });
    await choose(d, d.q('[data-slot-model="code_rag"]'), 'model-b');
    await d.click(d.q('[data-slot-save="code_rag"]'));
    await d.waitFor(() => d.q('[data-slots-damaged]'), { what: 'the damaged notice' });
    assert.match(d.q('[data-slots-damaged]').textContent, /Reset all restores the defaults/);
    assert.equal(d.qa('[data-slot-row]').length, 0);
  });
});

test('W4: GET 500 slots_damaged: the damaged notice; Reset all (confirmed) sends DELETE ?generation=0&confirm=all and the rows come back', async () => {
  let broken = true;
  const handler = makeHandler({
    slots: () => (broken ? json({ error: 'provider-slots.json is damaged; nothing was changed.', code: 'slots_damaged' }, 500) : adminBody({ generation: 0 })),
    del: () => { broken = false; return adminBody({ generation: 0 }); },
  });
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-slots-damaged]'), { what: 'the damaged notice' });
    assert.match(d.q('[data-slots-damaged]').textContent, /cannot be read.*Reset all restores the defaults for every slot\./);
    assert.ok(!/provider-slots\.json/.test(d.text()), 'no file names or raw server text');
    await d.click(d.q('[data-slots-reset-all]'));
    assert.equal(d.requests.filter((r) => r.method === 'DELETE').length, 0, 'nothing is sent before the confirm');
    assert.match(d.q('[data-slots-damaged]').textContent, /Put every slot back to its default\?/);
    await d.click(d.q('[data-slots-reset-all-confirm]'));
    await d.waitFor(() => d.qa('[data-slot-row]').length === 9, { what: 'the rows back' });
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/providers/slots?generation=0&confirm=all']);
    assert.equal(d.q('[data-slots-damaged]'), null);
  });
  // A member gets the plain notice and no button.
  await withDom(server, { role: 'member', handler: makeHandler({ slots: () => json({ error: 'damaged', code: 'slots_damaged' }, 500), status: () => json({ error: 'damaged', code: 'slots_damaged' }, 500) }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SlotEditor } = await d.ssr('/src/v2/surfaces/SlotEditor.tsx');
    await d.mount(d.React.createElement(SlotEditor, { admin: false }));
    await d.waitFor(() => d.q('[data-slots-damaged]'), { what: 'the member notice' });
    assert.match(d.q('[data-slots-damaged]').textContent, /An administrator can reset them\./);
    assert.equal(d.q('[data-slots-damaged] button'), null);
  });
});

test('W1: a member row with answeredBy null (the provider is not in view) says "Not available to you" instead of crashing', async () => {
  const body = memberBody();
  body.slots.find((r) => r.slot === 'creative').answeredBy = null;
  const errors = [];
  await withDom(server, { role: 'member', handler: makeHandler({ slots: () => body, status: () => ({ slots: STATUS.slots.map(({ slot, state }) => ({ slot, state })) }) }) }, async (d) => {
    d.w.addEventListener('error', (e) => errors.push(e.message));
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SlotEditor } = await d.ssr('/src/v2/surfaces/SlotEditor.tsx');
    await d.mount(d.React.createElement(SlotEditor, { admin: false }));
    await d.waitFor(() => d.qa('[data-slot-member-row]').length === 9, { what: 'nine member rows' });
    const row = d.q('[data-slot-member-row="creative"]');
    assert.equal(row.querySelector('[data-slot-answer]').getAttribute('data-slot-answer'), 'unavailable');
    assert.match(row.textContent, /Not available to you/);
    assert.match(d.q('[data-slot-member-row="code_rag"]').textContent, /This server · Engine label from data/);
    assert.deepEqual(errors, []);
  });
});

test('member: Engine > Connections shows a read-only "Who answers" list (no pickers, no save, no reset)', async () => {
  await withDom(server, { role: 'member', hash: '#/engine/connections', handler: makeHandler({ slots: memberBody, status: () => ({ slots: STATUS.slots.map(({ slot, state }) => ({ slot, state })) }) }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.waitFor(() => d.qa('[data-slot-member-row]').length === 9, { what: 'nine member rows' });
    const list = d.q('[data-slots-member]');
    assert.match(list.textContent, /Who answers/);
    assert.match(d.q('[data-slot-member-row="code_rag"]').textContent, /This server · Engine label from data/);
    assert.equal(list.querySelectorAll('select, input, button').length, 0, 'read only');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/providers/slots') && r.method !== 'GET').length, 0);
  });
});

test('flag off or a 404: nothing new; the Who answers what tab keeps its old link', async () => {
  // aiProviders off: the editor reads nothing and draws nothing.
  await withDom(server, { role: 'member', handler: makeHandler({ flags: { aiPane: true, aiProviders: false } }) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SlotEditor } = await d.ssr('/src/v2/surfaces/SlotEditor.tsx');
    await d.mount(d.React.createElement('div', { 'data-host': '' }, d.React.createElement(SlotEditor, { admin: false })));
    await d.settle(150);
    assert.equal(d.q('[data-host]').textContent, '');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/providers/slots')).length, 0);
  });
  // A server without the routes (404): #/ai/who shows the providers list as before, and the tab goes to the roles table.
  await withDom(server, { role: 'admin', hash: '#/ai/who', handler: makeHandler({ slots: () => json({ error: 'not found' }, 404) }) }, async (d) => {
    await openAiWho(d);
    await d.waitFor(() => d.q('[data-provider-detail]'), { what: 'the providers list' });
    await d.settle(100);
    assert.equal(d.q('[data-slots-editor]'), null);
    assert.equal(d.q('[data-ai-tab="providers"]').getAttribute('aria-current'), 'page');
    await d.click(d.q('[data-ai-tab="who"]'));
    assert.equal(d.w.location.hash, '#/engine/roles', 'the tab goes to the roles table');
  });
});

test('residency poll: every 10 s, and it stops when the editor closes or the tab is hidden', async () => {
  await withDom(server, { role: 'admin', handler: makeHandler() }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { SlotEditor, SLOT_STATUS_POLL_MS } = await d.ssr('/src/v2/surfaces/SlotEditor.tsx');
    assert.equal(SLOT_STATUS_POLL_MS, 10_000);
    const polls = () => d.requests.filter((r) => r.url === '/api/providers/slots/status').length;
    await d.mount(d.React.createElement(SlotEditor, { admin: true, pollMs: 100 }));
    await d.waitFor(() => polls() >= 3, { what: 'three status reads' });
    // Hidden tab: no reads while hidden (one already in flight may land).
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'hidden', configurable: true });
    await d.settle(150);
    const hidden = polls();
    await d.settle(500);
    assert.ok(polls() <= hidden + 1, `no polling while hidden (${hidden} → ${polls()})`);
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'visible', configurable: true });
    d.w.document.dispatchEvent(new d.w.Event('visibilitychange'));
    await d.waitFor(() => polls() > hidden + 1, { what: 'polling to resume when visible' });
    // Unmount: the timer is cleared.
    await d.mount(d.React.createElement('div'));
    await d.settle(50);
    const closed = polls();
    await d.settle(500);
    assert.equal(polls(), closed, 'no reads after the editor closes');
  });
});
