'use strict';
// Models page, "Get a model" (owner, 2026-12-08): one bar that takes a pasted Hugging Face link or id AND searches Hugging Face as the person types; two
// placements (one GPU + RAM, keeping a GPU free; or all GPUs, RAM last) worked out from the engine machine's cards; the model card's settings when the server
// has them; and no sample data anywhere on the page, with "Show unfinished features" on or off. Synthetic names only.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1073741824;
const card = (id, total = 16 * GIB, used = 0) => ({ id, kind: 'gpu', name: `Synth card ${id}`, inference: true, memTotalBytes: total, memUsedBytes: used });
const DEVICES = { measuredAt: new Date().toISOString(), machines: [
  { machineId: 'm1', name: 'Engine box', kind: 'engine', source: 'agent', reason: null, devices: [card('gpu0'), card('gpu1'), { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 64 * GIB, memUsedBytes: 8 * GIB }] },
] };
const BUDGET = { budgetGib: 72, minGib: 4, maxGib: 96, defaultGib: 24, auto: { gib: 72, vramGib: 32 } };
// The server's own reading of the same machine; a server without placement routes answers 404 (`noPlacement`).
const HARDWARE = { supported: true, devices: [{ index: 0, vramTotalMib: 16 * 1024 }, { index: 1, vramTotalMib: 16 * 1024 }], ram: { usableForModelsMib: 40 * 1024 } };
const noPlacement = (rel) => (rel === '/api/models/hardware' ? json({ error: 'Not found.' }, 404) : undefined);
const group = (quant, path, bytes) => ({ shardBase: '', shards: null, bytes, quant, projector: false, files: [{ path, bytes }], fit: [] });
const REPOS = {
  'owner/x-GGUF': [group('Q4_K_M', 'x-Q4_K_M.gguf', 10e9), group('Q8_0', 'x-Q8_0.gguf', 20e9), group('F16', 'x-F16.gguf', 40e9), group('F32', 'x-F32.gguf', 200e9)],
};
const result = (id) => ({ id, downloads: 5, options: [{ path: 'x-Q4_K_M.gguf', bytes: 10e9, quant: 'Q4_K_M', fits: true }], downloaded: [] });

function fixture({ search, cardAnswer, extra } = {}) {
  return (rel, method, body) => {
    const p = rel.split('?')[0];
    const params = new URL(`http://x${rel}`).searchParams;
    const own = extra?.(rel, method, body);
    if (own !== undefined) return own;
    if (p === '/api/models/installed') return [];
    if (p === '/api/stats') return { up: true };
    if (p === '/api/providers') return { providers: [] };
    if (p === '/api/models/machines') return { machines: [], services: [] };
    if (p === '/api/engine/devices') return DEVICES;
    if (p === '/api/models/hardware') return HARDWARE;
    if (p === '/api/models/inference-budget') return BUDGET;
    if (p === '/api/model-manager/search') return search ? search(params.get('q')) : { results: [result('owner/x-GGUF'), result('owner/y-GGUF')] };
    if (p === '/api/model-manager/search/repo') { const repo = params.get('repo'); return REPOS[repo] ? { repo, groups: REPOS[repo], gated: '' } : { repo, groups: [], error: '404 Client Error' }; }
    if (p === '/api/model-manager/card') return cardAnswer ? cardAnswer(params) : undefined;
    if (p === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free: 400e9 } } };
    if (p === '/api/model-manager/downloads' && method === 'GET') return { jobs: [] };
    if (p === '/api/model-manager/downloads' && method === 'POST') return { queued: ['x'] };
    return undefined;
  };
}

async function openGet(d) {
  (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  await d.mount(d.React.createElement(EngineSurface));
  await d.waitFor(() => d.q('[data-hub-search]'), { what: 'the bar' });
  await d.settle(80);
}
const field = (d) => d.q('[data-hub-search]');
const type = async (d, text) => d.setValue(field(d), text);
const enter = (d) => d.act(async () => { field(d).form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
const pasteInto = (d, text) => d.act(async () => {
  const e = new d.w.Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(e, 'clipboardData', { value: { getData: () => text } });
  field(d).dispatchEvent(e);
});
const key = (d, el, k) => d.act(async () => { el.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true })); });
const searches = (d) => d.requests.filter((r) => r.url.startsWith('/api/model-manager/search?')).map((r) => new URL(`http://x${r.url}`).searchParams.get('q'));
const lookups = (d) => d.requests.filter((r) => r.url.startsWith('/api/model-manager/search/repo'));
const results = (d) => d.qa('[data-hub-result]').map((n) => n.getAttribute('data-hub-result'));
const row = (d, quant) => d.q(`[data-quant-row="${quant}"]`);
const chip = (d, quant) => row(d, quant).querySelector('[data-fit-chip]').textContent;
const checked = (d) => d.qa('[data-quant-row] input[type="radio"]').findIndex((r) => r.checked);
const selected = (d) => d.q('[data-quant-row][data-selected]')?.getAttribute('data-quant-row');

test('search as you type: nothing under 2 characters; one search 300 ms after the last keystroke, with the latest text', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    await type(d, 's');
    await d.settle(450);
    assert.deepEqual(searches(d), [], 'one character is not searched');
    await type(d, 'sy');
    await d.settle(50);
    await type(d, 'syn');
    await d.settle(50);
    await type(d, 'synth');
    assert.deepEqual(searches(d), [], 'still waiting for the pause');
    await d.waitFor(() => d.q('[data-hub-result="owner/x-GGUF"]'), { what: 'results' });
    assert.deepEqual(searches(d), ['synth'], 'one request, for the final text');
    // Clearing the field drops the results.
    await type(d, '');
    assert.deepEqual(results(d), []);
  });
});

test('search as you type: the next keystroke aborts the request in flight, a loading state shows, and the late answer is ignored', async () => {
  const later = (ms, v) => new Promise((r) => setTimeout(() => r(v), ms));
  const handler = fixture({ search: (q) => (q === 'slow' ? later(600, { results: [result('owner/slow-GGUF')] }) : { results: [result('owner/fast-GGUF')] }) });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    const signals = [];
    const real = global.fetch;
    global.fetch = (input, init = {}) => { if (String(input).includes('/search?')) signals.push(init.signal); return real(input, init); };
    await openGet(d);
    await type(d, 'slow');
    await d.waitFor(() => signals.length === 1, { what: 'the first search' });
    assert.ok(d.q('[data-searching]'), 'a loading state while it is on its way');
    assert.equal(signals[0].aborted, false);
    await type(d, 'slower');
    assert.equal(signals[0].aborted, true, 'aborted by the next keystroke');
    await d.waitFor(() => d.q('[data-hub-result="owner/fast-GGUF"]'), { what: 'the new results' });
    await d.settle(700);
    assert.deepEqual(results(d), ['owner/fast-GGUF']);
    assert.equal(d.q('[data-searching]'), null);
    assert.equal(d.q('[role="alert"]'), null, 'an aborted search is not an error');
  });
});

test('paste vs search: a pasted link, id, id:quant or .gguf link opens at once without a search; a typed link waits for Enter; words are searched', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    await pasteInto(d, '  https://huggingface.co/owner/x-GGUF/tree/main  ');
    await d.waitFor(() => row(d, 'Q4_K_M'), { what: 'files from a pasted link' });
    assert.equal(lookups(d).length, 1);
    assert.equal(field(d).value, 'https://huggingface.co/owner/x-GGUF/tree/main');
    await pasteInto(d, 'owner/x-GGUF:Q8_0');
    await d.waitFor(() => selected(d) === 'Q8_0', { what: 'the pasted quant selected' });
    await pasteInto(d, 'https://files.example.net/m/x-Q4_0.gguf');
    await d.waitFor(() => d.q('[data-approve-from]'), { what: 'approve dialog for a .gguf link' });
    await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === 'Cancel'));
    await d.settle(400);
    assert.deepEqual(searches(d), [], 'nothing was searched for a paste');
    // Typing a link: no lookup and no error until Enter.
    const before = lookups(d).length;
    await type(d, 'https://huggingf');
    await d.settle(450);
    assert.equal(d.q('[role="alert"]'), null);
    assert.match(d.text(), /Press Enter to open this link\./);
    await type(d, 'https://huggingface.co/owner/x-GGUF');
    await d.settle(450);
    assert.equal(lookups(d).length, before);
    await enter(d);
    await d.waitFor(() => lookups(d).length === before + 1, { what: 'opened on Enter' });
    // A typed owner/name is a search (it may be half typed); a typed owner/name:QUANT opens the repository.
    await type(d, 'owner/x');
    await d.waitFor(() => searches(d).includes('owner/x'), { what: 'search for a half-typed id' });
    await type(d, 'owner/x-GGUF:F16');
    await d.waitFor(() => selected(d) === 'F16', { what: 'typed id:quant opens' });
    assert.equal(searches(d).includes('owner/x-GGUF:F16'), false);
  });
});

test('the way out to huggingface.co carries the typed words, opens in a new tab and tells nothing about this page', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    const a = () => d.q('a[data-hub-link]');
    assert.equal(a().getAttribute('href'), 'https://huggingface.co/models?library=gguf');
    await type(d, 'tiny chat model');
    assert.equal(a().getAttribute('href'), 'https://huggingface.co/models?library=gguf&search=tiny%20chat%20model');
    assert.equal(a().getAttribute('target'), '_blank');
    assert.equal(a().getAttribute('rel'), 'noopener noreferrer');
  });
});

test('keyboard: arrow down from the bar walks the results, up and Escape come back; Escape in the bar clears it', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    await type(d, 'synth');
    await d.waitFor(() => results(d).length === 2, { what: 'results' });
    const buttons = () => d.qa('[data-result-button]');
    field(d).focus();
    await key(d, field(d), 'ArrowDown');
    assert.equal(d.w.document.activeElement, buttons()[0]);
    await key(d, buttons()[0], 'ArrowDown');
    assert.equal(d.w.document.activeElement, buttons()[1]);
    await key(d, buttons()[1], 'ArrowUp');
    await key(d, buttons()[0], 'ArrowUp');
    assert.equal(d.w.document.activeElement, field(d));
    await key(d, field(d), 'ArrowDown');
    await key(d, buttons()[0], 'Escape');
    assert.equal(d.w.document.activeElement, field(d));
    await key(d, field(d), 'Escape');
    assert.equal(field(d).value, '');
    assert.deepEqual(results(d), []);
  });
});

test('empty, failed and rate-limited searches say so in plain words; Try again searches again', async () => {
  let limited = true;
  const handler = fixture({ search: (q) => (q === 'none' ? { results: [] } : q === 'busy' && limited ? json({ error: 'slow down' }, 429) : q === 'down' ? { results: [], error: 'ConnectionError: x' } : { results: [result('owner/x-GGUF')] }) });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await openGet(d);
    await type(d, 'none');
    await d.waitFor(() => d.q('[data-search-none]'), { what: 'empty' });
    assert.equal(d.q('[data-search-none]').textContent, 'Nothing found for “none”.');
    await type(d, 'down');
    await d.waitFor(() => d.q('[role="alert"]'), { what: 'hub down' });
    assert.match(d.q('[role="alert"]').textContent, /Could not reach Hugging Face/);
    await type(d, 'busy');
    await d.waitFor(() => /limiting requests/.test(d.q('[role="alert"]')?.textContent ?? ''), { what: 'rate limit' });
    assert.doesNotMatch(d.text(), /slow down|ConnectionError/);
    limited = false;
    await d.click(d.qa('button').find((b) => b.textContent.trim() === 'Try again'));
    await d.waitFor(() => d.q('[data-hub-result="owner/x-GGUF"]'), { what: 'results after retry' });
    assert.equal(d.q('[role="alert"]'), null);
  });
});

test('fit math with two GPUs and RAM: one card then RAM leaves the other card out; all cards first, RAM last', async () => {
  const { placeFit, bestChoice, hardwareOf } = await server.ssrLoadModule('/src/v2/data/model-fit.ts');
  const hw = { cards: [16 * GIB, 16 * GIB], ramBytes: 40 * GIB };
  const card90 = 16 * GIB * 0.9;
  const one = (b, h = hw) => placeFit(b, h, 'single-gpu');
  const all = (b, h = hw) => placeFit(b, h, 'all-gpus');
  // 10 GB (11 GB with overhead) sits on one card either way.
  assert.deepEqual(one(10e9), { verdict: 'fits', reason: 'gpu', gpus: [0] });
  assert.deepEqual(all(10e9), { verdict: 'fits', reason: 'gpu', gpus: [0] });
  // 20 GB: both cards, or one card and the rest in RAM.
  assert.deepEqual(all(20e9), { verdict: 'fits', reason: 'gpu', gpus: [0, 1] });
  assert.deepEqual(one(20e9), { verdict: 'tight', reason: 'ramSpill', gpus: [0], ramBytes: 20e9 * 1.1 - card90 });
  assert.deepEqual(all(40e9), { verdict: 'tight', reason: 'ramSpill', gpus: [0, 1], ramBytes: 40e9 * 1.1 - 2 * card90 });
  // 60 GB: too big for one card + RAM, still runs on both cards + RAM.
  assert.equal(one(60e9).verdict, 'tooBig');
  assert.equal(one(60e9).haveBytes, card90 + 40 * GIB, 'the other card is not counted');
  assert.equal(all(60e9).verdict, 'tight');
  assert.equal(all(200e9).verdict, 'tooBig');
  // The larger card is the one used; between equal cards the emptier one, so the chip names it.
  assert.deepEqual(one(10e9, { cards: [8 * GIB, 24 * GIB], ramBytes: null }).gpus, [1]);
  assert.deepEqual(one(10e9, { cards: [16 * GIB, 16 * GIB], used: [9 * GIB, 0], ramBytes: null }).gpus, [1]);
  // Cards not read: the total graphics memory answers for all cards only.
  const totals = { cards: [], ramBytes: 8 * GIB, vramBytes: 32 * GIB };
  assert.deepEqual(all(20e9, totals), { verdict: 'fits', reason: 'gpu', gpus: [] });
  assert.deepEqual(one(20e9, totals), { verdict: 'unknown', reason: 'noReading' });
  // Graphics that share the RAM are not a second card.
  const shared = { id: 'm', name: null, kind: 'engine', source: 'agent', reason: null, devices: [{ ...card('i'), usesRam: true, kind: 'igpu' }, { ...card('g'), usesRam: false }] };
  assert.deepEqual(hardwareOf(shared, null).cards, [16 * GIB]);
  // The suggestion: the largest quantised file wholly on the cards; full precision only when nothing else fits; else the smallest spill.
  const files = [{ quant: 'Q4_K_M', bytes: 10e9 }, { quant: 'Q8_0', bytes: 20e9 }, { quant: 'F16', bytes: 27e9 }];
  assert.equal(bestChoice(files, (c) => all(c.bytes)).quant, 'Q8_0');
  assert.equal(bestChoice(files, (c) => one(c.bytes)).quant, 'Q4_K_M');
  assert.equal(bestChoice([files[1], files[2]], (c) => one(c.bytes)).quant, 'Q8_0', 'nothing fits one card: the smallest spill');
  assert.equal(bestChoice([], (c) => one(c.bytes)), null);
});

test('the placement picker changes every chip and the suggested file, is remembered, and goes with the download', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => row(d, 'Q4_K_M'), { what: 'files' });
    const mode = (v) => d.q(`[data-placement] input[value="${v}"]`);
    assert.equal(mode('single-gpu').checked, true, 'one GPU is the default');
    assert.match(mode('single-gpu').closest('label').textContent, /One GPU \+ RAM \(keeps a GPU free\)/);
    assert.match(mode('all-gpus').closest('label').textContent, /All GPUs/);
    assert.equal(chip(d, 'Q4_K_M'), 'Fits GPU0');
    assert.equal(chip(d, 'Q8_0'), 'GPU0 + 6.5 GB RAM');
    assert.equal(chip(d, 'F32'), 'Too big');
    assert.equal(selected(d), 'Q4_K_M');
    assert.equal(checked(d), 0);
    await d.click(mode('all-gpus'));
    assert.equal(chip(d, 'Q8_0'), 'Fits GPU0 + GPU1');
    assert.equal(selected(d), 'Q8_0', 'the best file for all cards');
    // A pick by hand holds until the placement changes.
    await d.click(row(d, 'F16').querySelector('input[type="radio"]'));
    assert.equal(selected(d), 'F16');
    await d.click(row(d, 'Q8_0').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-confirm]'), { what: 'dialog' });
    assert.equal(d.q('[data-approve-mode]').textContent, 'Planned for: All GPUs');
    assert.equal(d.q('[data-approve-too-big]'), null);
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'cold pasted repo requires the extra yes');
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'POST' && r.url === '/api/model-manager/downloads'), { what: 'download' });
    assert.equal(d.requests.find((r) => r.method === 'POST' && r.url === '/api/model-manager/downloads').body.placement, 'all-gpus');
    assert.equal(d.w.localStorage.getItem('noevia.v2.models.placement'), 'all-gpus');
  });
});

test('settings from the model card: shown for the selected file when the server answers; hidden on 404', async () => {
  const asked = [];
  const cardAnswer = (params) => { asked.push([params.get('repo'), params.get('file')]); return { sampling: { temperature: 0.7, top_p: 0.95 }, contextLength: 32768, chatTemplate: true, kind: 'chat' }; };
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture({ cardAnswer }) }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => d.q('[data-card-settings]'), { what: 'card settings' });
    const text = d.q('[data-card-settings]').textContent;
    assert.match(text, /Settings from the model card/);
    assert.match(text, /temperature0\.7[\s\S]*top_p0\.95[\s\S]*Context32768 tokens[\s\S]*Chat templateIncluded/);
    assert.deepEqual(asked.at(-1), ['owner/x-GGUF', 'x-Q4_K_M.gguf']);
    await d.click(row(d, 'Q8_0').querySelector('input[type="radio"]'));
    await d.waitFor(() => asked.at(-1)[1] === 'x-Q8_0.gguf', { what: 'asked for the newly picked file' });
  });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture() }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => row(d, 'Q4_K_M'), { what: 'files' });
    await d.settle(150);
    assert.ok(d.requests.some((r) => r.url.startsWith('/api/model-manager/card?')), 'it was asked');
    assert.equal(d.q('[data-card-settings]'), null);
    assert.equal(d.q('[role="alert"]'), null, 'a server without the route is not an error');
  });
});

const MIB_GIB = 1024;
const PLAN = { fits: true, problem: null, devices: [1], keptFree: [0], estimate: { gpuMib: 14 * MIB_GIB, ramMib: 6 * MIB_GIB, weightsMib: 18 * MIB_GIB, kvMib: 2 * MIB_GIB },
  reasons: [{ knob: 'ctx', value: '32768', why: 'the model card allows it' }] };
const plans = (d) => d.requests.filter((r) => r.method === 'POST' && r.url === '/api/models/plan').map((r) => r.body);

test("the server's plan for the selected file: chip, card kept free, estimate and reasons; asked again for another file or placement", async () => {
  const handler = fixture({ extra: (rel, method, body) => {
    if (rel === '/api/models/hardware') return { supported: true, devices: [{ index: 0, vramTotalMib: 16 * MIB_GIB }, { index: 1, vramTotalMib: 16 * MIB_GIB }], ram: { usableForModelsMib: 40 * MIB_GIB } };
    if (rel === '/api/models/plan') return body.file === 'x-F32.gguf' ? { ...PLAN, fits: false, problem: 'too big for this machine', devices: [], keptFree: [] } : PLAN;
    return undefined;
  } });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => d.q('[data-plan]'), { what: 'the plan' });
    assert.deepEqual(plans(d).at(-1), { repo: 'owner/x-GGUF', file: 'x-Q4_K_M.gguf', mode: 'single-gpu' });
    assert.equal(chip(d, 'Q4_K_M'), 'GPU1 + 6.4 GB RAM', "the selected chip is the plan's");
    assert.equal(chip(d, 'F32'), 'Too big', 'the others stay estimates');
    assert.equal(d.q('[data-plan-free]').textContent, 'Left free for other models: GPU0.');
    assert.match(d.q('[data-plan-estimate]').textContent, /Estimated memory: 15(\.0)? GB graphics, 6\.4 GB system RAM\. Weights 19\.3 GB, context 2\.1 GB\./);
    assert.match(d.q('[data-plan-reasons]').textContent, /ctx 32768: the model card allows it/);
    await d.click(d.q('[data-placement] input[value="all-gpus"]'));
    await d.waitFor(() => plans(d).at(-1).mode === 'all-gpus', { what: 'asked again for all GPUs' });
    await d.click(row(d, 'F32').querySelector('input[type="radio"]'));
    await d.waitFor(() => d.q('[data-plan="no"]'), { what: 'a refusal' });
    assert.equal(d.q('[data-plan-problem]').textContent, 'too big for this machine');
    assert.equal(d.q('[data-plan-free]'), null);
  });
});

test('a server without placement routes offers no choice: no picker, no plan asked, an all-cards estimate, and the download says nothing about placement', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: fixture({ extra: noPlacement }) }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => row(d, 'Q4_K_M'), { what: 'files' });
    await d.settle(150);
    assert.equal(d.q('[data-placement]'), null);
    assert.deepEqual(plans(d), []);
    assert.equal(d.q('[data-plan]'), null);
    assert.equal(chip(d, 'Q8_0'), 'Fits GPU0 + GPU1');
    await d.click(row(d, 'F32').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-confirm]'), { what: 'dialog' });
    assert.equal(d.q('[data-approve-mode]'), null);
    assert.match(d.q('[data-approve-too-big]').textContent, /^Too big for .*: it will download, but it may not load\.$/);
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'cold pasted repo requires the extra yes');
    await d.click(d.q('[data-approve-untrusted-confirm]'));
    await d.click(d.q('[data-approve-confirm]'));
    await d.waitFor(() => d.requests.some((r) => r.method === 'POST' && r.url === '/api/model-manager/downloads'), { what: 'download' });
    assert.equal('placement' in d.requests.find((r) => r.method === 'POST' && r.url === '/api/model-manager/downloads').body, false);
  });
});

test('one failed plan says so quietly and leaves the estimate', async () => {
  const handler = fixture({ extra: (rel) => (rel === '/api/models/plan' ? json({ error: 'The model host did not answer.' }, 502) : undefined) });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler }, async (d) => {
    await openGet(d);
    await pasteInto(d, 'owner/x-GGUF');
    await d.waitFor(() => d.q('[data-plan-failed]'), { what: 'a quiet line' });
    assert.equal(d.q('[role="alert"]'), null);
  });
});

const SAMPLE = /owner\/fast-9B-GGUF|owner\/chat-27B-GGUF|owner\/large-122B-GGUF|Flint-2|Cand [123]|Start auto-tune|4,812|Phase 2 wires|sample data|Preview\./i;
test('no sample data on any Models page section, with "Show unfinished features" on or off', async () => {
  for (const unfinished of [false, true]) {
    for (const hash of ['#/engine/get', '#/engine/autotune', '#/engine/usage']) {
      await withDom(server, { role: 'admin', hash, handler: fixture() }, async (d) => {
        const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
        const { UnfinishedOverride } = await d.ssr('/src/v2/lib/unfinished.tsx');
        await d.mount(d.React.createElement(UnfinishedOverride, { value: unfinished }, d.React.createElement(EngineSurface)));
        await d.settle(150);
        assert.doesNotMatch(d.text(), SAMPLE, `${hash} switch ${unfinished}`);
        assert.equal(d.q('[role="note"]'), null, `${hash}: no preview strip (switch ${unfinished})`);
        if (hash === '#/engine/get') assert.ok(d.q('[data-hub-search]'), 'the one bar, whatever the switch says');
      });
    }
  }
});

test('auto-tune on a server without the routes: "not available yet", not an error', async () => {
  const models = [{ name: 'synth-chat-8b', sizeGB: 5, loaded: false, labels: [], maxContext: 8192, suggested: false }];
  const handler = fixture({ extra: (rel) => (rel === '/api/models/installed' ? models : rel.startsWith('/api/models/autotune') ? json({ error: 'Not found.' }, 404) : undefined) });
  await withDom(server, { role: 'admin', hash: '#/engine/autotune', handler }, async (d) => {
    // The model list is cached across the tests of one file: this one has its own models.
    (await d.ssr('/src/shared/model-reads.ts')).invalidateModelReads();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface));
    await d.waitFor(() => d.q('[data-tune-queue-unavailable]') && d.q('[data-tune-unavailable]'), { what: 'both say not available' });
    assert.match(d.q('[data-tune-queue-unavailable]').textContent, /not available yet/);
    assert.match(d.q('[data-tune-unavailable]').textContent, /not available yet/);
    assert.equal(d.q('[role="alert"]'), null);
  });
});
