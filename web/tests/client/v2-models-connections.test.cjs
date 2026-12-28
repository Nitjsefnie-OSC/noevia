'use strict';
// Models & connections (2026-12-01 redesign of the Engine page): the model list grouped by state, the "Get a model" paste field (Hugging
// Face link or id, size preview, start), and Connections (one card per cloud account, other services and engine addresses).
// The pure paste reader is loaded through Vite SSR; the screens are rendered in jsdom with a fetch stub that keeps the server's state
// between requests (v2-dom-harness.cjs; not a real browser: no layout, no real focus handling).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

// ---------- The paste reader ----------

test('paste reader: Hugging Face links, ids, tags and file paths; bad input is named, never guessed', async () => {
  const { parseModelPaste } = await server.ssrLoadModule('/src/v2/data/hf-paste.ts');
  const hf = (repo, file = null, quant = null) => ({ kind: 'hf', repo, file, quant });
  assert.deepEqual(parseModelPaste('https://huggingface.co/owner/model-8B-GGUF'), hf('owner/model-8B-GGUF'));
  assert.deepEqual(parseModelPaste('  huggingface.co/owner/model-8B-GGUF/tree/main  '), hf('owner/model-8B-GGUF'));
  assert.deepEqual(parseModelPaste('https://hf.co/owner/model-8B-GGUF?library=gguf'), hf('owner/model-8B-GGUF'));
  assert.deepEqual(parseModelPaste('https://huggingface.co/owner/model-8B-GGUF/blob/main/model-8B-Q4_K_M.gguf'), hf('owner/model-8B-GGUF', 'model-8B-Q4_K_M.gguf'));
  assert.deepEqual(parseModelPaste('https://huggingface.co/a/b/resolve/main/sub%20dir/x-Q8_0.gguf?download=true'), hf('a/b', 'sub dir/x-Q8_0.gguf'));
  assert.deepEqual(parseModelPaste('owner/model-8B-GGUF'), hf('owner/model-8B-GGUF'));
  assert.deepEqual(parseModelPaste('owner/model-8B-GGUF:Q4_K_M'), hf('owner/model-8B-GGUF', null, 'Q4_K_M'));
  assert.deepEqual(parseModelPaste('owner/model-8B-GGUF:model-8B-Q6_K.gguf'), hf('owner/model-8B-GGUF', 'model-8B-Q6_K.gguf'));
  assert.deepEqual(parseModelPaste('owner/model-8B-GGUF/UD/model-8B-UD-Q4_K_XL.gguf'), hf('owner/model-8B-GGUF', 'UD/model-8B-UD-Q4_K_XL.gguf'));
  assert.deepEqual(parseModelPaste('https://example.org/models/tiny-Q4_0.gguf'), { kind: 'url', url: 'https://example.org/models/tiny-Q4_0.gguf', filename: 'tiny-Q4_0.gguf', host: 'example.org' });
  const reason = (v) => parseModelPaste(v).reason;
  assert.equal(reason(''), 'empty');
  assert.equal(reason('   '), 'empty');
  assert.equal(reason('synth'), 'badRepo');
  assert.equal(reason('owner/../etc'), 'badRepo');
  assert.equal(reason('owner/name:bad tag'), 'notModel');
  assert.equal(reason('https://huggingface.co/models?search=synth'), 'notModel');
  assert.equal(reason('https://huggingface.co/datasets/a/b'), 'notModel');
  assert.equal(reason('https://huggingface.co/a/b/blob/main/README.md'), 'notGguf');
  assert.equal(reason('http://example.org/x.gguf'), 'insecure');
  assert.equal(reason('ftp://example.org/x.gguf'), 'notModel');
  assert.equal(reason('https://example.org/page.html'), 'notGguf');
  assert.equal(reason('owner/name/../../x.gguf'), 'badRepo');
});

// ---------- A world: models, the model service and providers ----------

const MODELS = () => [
  { name: 'synth-27b', sizeGB: 17.1, loaded: true, labels: ['vision'], maxContext: 131072, suggested: false, source: 'cache' },
  { name: 'flash-9b', sizeGB: 9.4, loaded: false, labels: [], maxContext: 65536, suggested: false, source: 'cache' },
  { name: 'nap-4b', sizeGB: 2.5, loaded: true, status: 'sleeping', labels: [], maxContext: 32768, suggested: false, source: 'cache' },
  ...['lib-a', 'lib-b', 'lib-c'].map((name) => ({ name, sizeGB: null, loaded: false, failed: true, missingFile: true, labels: [], maxContext: null, suggested: false })),
];
const REPO = {
  repo: 'owner/model-8B-GGUF',
  groups: [
    { shardBase: '', shards: null, bytes: 5.03e9, quant: 'Q4_K_M', projector: false, files: [{ path: 'model-8B-Q4_K_M.gguf', bytes: 5.03e9 }], fit: [{ name: 'B50', verdict: 'fits' }] },
    { shardBase: '', shards: null, bytes: 8.71e9, quant: 'Q8_0', projector: false, files: [{ path: 'model-8B-Q8_0.gguf', bytes: 8.71e9 }], fit: [{ name: 'B50', verdict: 'tight' }] },
    { shardBase: 'BF16/model-8B-BF16', shards: 2, bytes: 16.4e9, quant: 'BF16', projector: false, files: [{ path: 'BF16/model-8B-BF16-00001-of-00002.gguf', bytes: 8.2e9 }, { path: 'BF16/model-8B-BF16-00002-of-00002.gguf', bytes: 8.2e9 }], fit: [{ name: 'B50', verdict: 'oom' }] },
    { shardBase: '', shards: null, bytes: 0.7e9, quant: null, projector: true, files: [{ path: 'mmproj-F16.gguf', bytes: 0.7e9 }], fit: [] },
  ],
};

function world(over = {}) {
  const st = {
    models: MODELS(), roles: { fast: 'flash-9b', smart: 'synth-27b' }, free: 200e9, jobs: [], providers: [], nextId: 1, routing: { enabled: true, mode: 'hybrid', cloud: { providerId: '', fast: '', smart: '', code: '' } },
    testRefuses: false, delays: {}, hub: {}, setUps: [], unregistered: [], sectionsFail: false, ...over,
  };
  const later = (ms, v) => new Promise((r) => setTimeout(() => r(v), ms));
  st.handler = (rel, method, body) => {
    // A route can be made slow on purpose (out-of-order answers): `delays[url]` milliseconds, once.
    const wait = st.delays[`${method} ${rel}`];
    if (wait) { delete st.delays[`${method} ${rel}`]; return later(wait, undefined).then(() => st.handler(rel, method, body)); }
    if (rel === '/api/models/installed') return st.models;
    if (rel === '/api/stats') return { up: true };
    if (rel === '/api/auto-roles' && method === 'GET') return { configured: true, roles: st.roles };
    if (rel === '/api/auto-roles' && method === 'PUT') { st.roles = body; return { configured: true }; }
    if (rel.startsWith('/api/model-manager/search/repo?repo=')) {
      const repo = decodeURIComponent(rel.split('=')[1]);
      if (st.hub[repo]) return st.hub[repo];
      return repo === REPO.repo ? REPO : { repo, groups: [], error: '404 Client Error' };
    }
    if (rel === '/api/model-manager/overview') return { modelsDir: { path: '/models', disk: { free: st.free } } };
    if (rel === '/api/model-manager/downloads' && method === 'POST') { st.jobs.push({ id: `j${st.jobs.length + 1}`, repo: body.repo, filename: body.path || body.filename || `${body.shardBase}-00001-of-00002.gguf`, status: 'queued', pct: 0 }); return { queued: [body.path || body.shardBase || body.filename] }; }
    if (rel === '/api/model-manager/downloads' && method === 'GET') return { jobs: st.jobs };
    let c;
    if ((c = /^\/api\/model-manager\/downloads\/(\w+)\/cancel$/.exec(rel)) && method === 'POST') { st.jobs = st.jobs.map((j) => (j.id === c[1] ? { ...j, status: 'canceled' } : j)); return { ok: true }; }
    if ((c = /^\/api\/model-manager\/sections\/([^/]+)\/safe-defaults$/.exec(rel)) && method === 'POST') { st.setUps.push(decodeURIComponent(c[1])); return { ok: true }; }
    if (rel === '/api/models/presets/reload' && method === 'POST') return { unloaded: [] };
    if (rel === '/api/model-manager/sections' && method === 'GET') return st.sectionsFail ? json({ error: 'x' }, 500) : { revision: 'r0', unregistered: st.unregistered };
    if (rel.startsWith('/api/models/autotune?model=')) return { job: null, history: [] };
    if (rel === '/api/providers' && method === 'GET') return { providers: st.providers };
    if (rel === '/api/providers/test' && method === 'POST') return st.testRefuses ? json({ error: 'Error: 401 at /srv/x', code: 'providerAuth' }, 400) : { ok: true, models: ['m1'] };
    if (rel === '/api/providers' && method === 'POST') {
      const p = { id: `p${st.nextId++}`, label: body.label, baseUrl: body.baseUrl.replace(/\/+$/, ''), apiKeyMasked: body.apiKey ? `••••${body.apiKey.slice(-4)}` : null, defaultModel: body.defaultModel, shared: !!body.shared };
      st.providers.push(p); return p;
    }
    let m;
    if ((m = /^\/api\/providers\/(p\d+)$/.exec(rel)) && method === 'DELETE') { if (st.failDelete) return json({ error: 'x' }, 502); st.providers = st.providers.filter((p) => p.id !== m[1]); return { ok: true }; }
    if ((m = /^\/api\/providers\/(p\d+)$/.exec(rel)) && method === 'PUT') {
      st.providers = st.providers.map((p) => (p.id === m[1] ? { ...p, defaultModel: body.defaultModel, contextTokens: body.contextTokens ?? undefined, ...(body.apiKey ? { apiKeyMasked: `••••${body.apiKey.slice(-4)}` } : {}) } : p));
      return st.providers.find((p) => p.id === m[1]);
    }
    if (rel === '/api/routing-mode') return st.routing;
    if (rel.startsWith('/api/models/machines')) return { machines: [{ id: 'local', builtIn: true, name: null, address: null, services: ['chatFast', 'chatSmart', 'embedding'] }, { id: 'm2', name: 'MODELHOST', address: '10.0.0.2', services: [] }], services: [{ id: 'chatFast', mode: 'chat', machine: 'local' }, { id: 'chatSmart', mode: 'chat', machine: 'local' }, { id: 'embedding', mode: 'reindex', machine: 'm2', model: 'embed-small' }], health: { services: {}, machines: { local: 'up', m2: 'up' } } };
    return undefined;
  };
  return st;
}

async function page(d) {
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  await d.mount(d.React.createElement(EngineSurface));
  await d.settle(120);
}
const button = (d, text) => d.qa('button').find((b) => b.textContent.trim() === text);
/** A button that is off the accessible way: aria-disabled, never the disabled attribute (a disabled button that has focus drops it). */
const off = (b) => { assert.ok(b, 'the button exists'); assert.equal(b.hasAttribute('disabled'), false, 'not the disabled attribute'); return b.getAttribute('aria-disabled') === 'true'; };
const dialogButton = (d, label) => d.qa('[role="alertdialog"] button').find((b) => b.textContent.trim() === label);

// ---------- Grouping ----------

test('the model list is grouped: Loaded now, Ready, and the not-found entries folded behind a count; a sleeping model reads as ready', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    const names = (id) => d.qa(`[aria-labelledby="v2-models-${id}"] [data-model]`).map((li) => li.getAttribute('data-model'));
    assert.deepEqual(names('loaded'), ['synth-27b']);
    assert.deepEqual(names('ready'), ['flash-9b', 'nap-4b']);
    assert.deepEqual(names('notFound'), [], 'folded');
    assert.match(d.q('#v2-models-loaded').textContent, /Loaded now\s*1/);
    assert.match(d.q('#v2-models-ready').textContent, /Ready\s*2/);
    assert.match(d.q('#v2-models-notFound').textContent, /Not found by the app\s*3/);
    assert.match(d.text(), /1 loaded now · 3 on this server/);
    // The row says size, context and the chat roles it holds at a glance.
    const row = d.q('[data-model="synth-27b"]').textContent;
    assert.match(row, /17\.1 GB/);
    assert.match(row, /128K context/);
    assert.match(row, /Smart/);
    await d.click(d.q('button[aria-controls="v2-models-notFound-list"]'));
    assert.deepEqual(names('notFound'), ['lib-a', 'lib-b', 'lib-c']);
    assert.doesNotMatch(d.text(), /file missing|gone from the disk/);
  });
});

test('an opened row offers one set of actions: Unload or Load, Use it for a role, Delete; setting a role saves the whole set', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await d.click(d.q('[data-model="flash-9b"] > button'));
    assert.equal(d.q('[data-model="flash-9b"] > button').getAttribute('aria-expanded'), 'true');
    assert.ok(d.q('button[aria-label="Load flash-9b"]'));
    assert.ok(d.q('button[aria-label="Delete flash-9b"]'));
    const select = d.q('[data-model="flash-9b"] select');
    await d.act(async () => {
      Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(select, 'code');
      select.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    });
    await d.click(button(d, 'Set role'));
    await d.settle(120);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/auto-roles' && r.method === 'PUT').body, { fast: 'flash-9b', smart: 'synth-27b', code: 'flash-9b', creative: '', vision: '' }, 'the same whole body Settings sends');
    assert.match(d.text(), /flash-9b now answers as Code/);
  });
});

async function useItFor(d, model, role) {
  await d.click(d.q(`[data-model="${model}"] > button`));
  const select = d.q(`[data-model="${model}"] select`);
  await d.act(async () => {
    Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(select, role);
    select.dispatchEvent(new d.w.Event('change', { bubbles: true }));
  });
  await d.click(button(d, 'Set role'));
  await d.settle(120);
}

test('R5: "Use it for" with a gone optional role elsewhere sends a valid body (the gone role is cleared) instead of failing the whole save, and says so', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'synth-27b', vision: 'lib-a' }; // lib-a's file is missing
  // Like the server: one name this engine does not list refuses the whole save.
  const listed = () => st.models.filter((m) => !m.missingFile).map((m) => m.name);
  const inner = st.handler;
  st.handler = (rel, method, body, requests) => (rel === '/api/auto-roles' && method === 'PUT' && Object.values(body).filter(Boolean).some((n) => !listed().includes(n)) ? json({ error: 'unknown model(s): lib-a' }, 400) : inner(rel, method, body, requests));
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await useItFor(d, 'flash-9b', 'code');
    const puts = d.requests.filter((r) => r.url === '/api/auto-roles' && r.method === 'PUT');
    assert.equal(puts.length, 1);
    assert.deepEqual(puts[0].body, { fast: 'flash-9b', smart: 'synth-27b', code: 'flash-9b', creative: '', vision: '' }, 'the gone Vision role is sent empty, not as it was');
    assert.match(d.text(), /flash-9b now answers as Code\. These roles named a model that is gone and were reset: Vision\./);
    assert.equal(d.q('[role="alert"]'), null);
    assert.deepEqual(st.roles, puts[0].body, 'the server accepted it');
  });
});

test('R5: "Use it for" with a gone Fast or Smart elsewhere sends nothing, says which role needs fixing first, and links to the Engine settings', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'retired-model' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await useItFor(d, 'flash-9b', 'code');
    assert.equal(d.requests.filter((r) => r.url === '/api/auto-roles' && r.method === 'PUT').length, 0, 'nothing that the server would refuse is sent');
    assert.equal(d.q('[role="alert"]').textContent, 'Another role needs fixing first: Smart. Its model is gone or runs on another machine, and Fast and Smart cannot be empty. Choose a model for it in Settings > Accounts & AI > Local engine & models, then try again.');
    assert.ok(button(d, 'Open Engine settings'), 'a way to the page that fixes it');
  });
});

// "Use it for" warns BEFORE Set role (#3505): the same checks as Settings, shown under the picker, and nothing is ever reset silently.
const openRole = async (d, model, role) => {
  if (d.q(`[data-model="${model}"] > button`).getAttribute('aria-expanded') !== 'true') await d.click(d.q(`[data-model="${model}"] > button`));
  const sel = d.q(`[data-model="${model}"] select`);
  await d.act(async () => {
    Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(sel, role);
    sel.dispatchEvent(new d.w.Event('change', { bubbles: true }));
  });
  await d.settle(120);
};
const puts = (d) => d.requests.filter((r) => r.url === '/api/auto-roles' && r.method === 'PUT');
/** The editor's route as the server answers it when another machine serves a role's model (that model is not in this engine's list). */
const withMachineVision = (st, model) => {
  const inner = st.handler;
  st.handler = (rel, method, body, requests) => {
    if (rel === '/api/auto-roles' && method === 'GET') return { configured: true, roles: st.roles, machineModels: [{ model, machine: { id: 'm9', name: 'Garage box' }, roles: ['vision'] }] };
    if (rel === '/api/auto-roles' && method === 'PUT' && Object.values(body).includes(model)) return json({ error: `unknown model(s): ${model}` }, 400);
    return inner(rel, method, body, requests);
  };
};

test('item 2: an untouched Vision that another machine serves is NOT silently reset: the warning shows before Set role, Set role is off, and the fix-first path is offered', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'synth-27b', vision: 'remote-70b' };
  withMachineVision(st, 'remote-70b');
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    // Before anything is pressed:
    assert.equal(puts(d).length, 0);
    assert.equal(d.q('[role="alert"]').textContent, 'Another machine serves a role that this save would clear: Vision. Only models installed here can be saved, so choose a model for it in Settings > Accounts & AI > Local engine & models first, then try again.');
    assert.ok(!/is gone|were reset/.test(d.q('[data-model="flash-9b"]').textContent), 'it is not called gone, and nothing was reset');
    assert.ok(off(button(d, 'Set role')), 'blocked until the person fixes it');
    assert.ok(button(d, 'Open Engine settings'), 'a plain way to the page that fixes it');
    await d.click(button(d, 'Set role'));
    assert.equal(puts(d).length, 0, 'nothing is sent, so nothing is reset');
    assert.deepEqual(st.roles, { fast: 'flash-9b', smart: 'synth-27b', vision: 'remote-70b' }, 'the saved roles are untouched');
    // Choosing Vision itself for this model replaces the machine-served model, so there is nothing left to warn about.
    await openRole(d, 'flash-9b', 'vision');
    assert.equal(d.q('[data-model="flash-9b"] [role="alert"]'), null);
    assert.ok(!off(button(d, 'Set role')));
  });
});

test('item 2: a gone optional role is warned about BEFORE Set role, then reset to Automatic and said so; a reset the person has not seen yet is shown first, not applied', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'synth-27b', vision: 'lib-a' }; // lib-a's file is missing
  const listed = () => st.models.filter((m) => !m.missingFile).map((m) => m.name);
  const inner = st.handler;
  st.handler = (rel, method, body, requests) => (rel === '/api/auto-roles' && method === 'PUT' && Object.values(body).filter(Boolean).some((n) => !listed().includes(n)) ? json({ error: 'unknown model(s): lib-a' }, 400) : inner(rel, method, body, requests));
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    assert.equal(puts(d).length, 0, 'nothing is saved yet');
    assert.equal(d.q('[data-model="flash-9b"] [role="status"]').textContent, 'Setting this role also resets Vision to Automatic, because its model is gone.', 'said before the press');
    assert.ok(!off(button(d, 'Set role')), 'a gone optional role does not block it');
    await d.click(button(d, 'Set role'));
    await d.settle(120);
    assert.equal(puts(d).length, 1);
    assert.deepEqual(puts(d)[0].body, { fast: 'flash-9b', smart: 'synth-27b', code: 'flash-9b', creative: '', vision: '' });
    assert.match(d.text(), /flash-9b now answers as Code\. These roles named a model that is gone and were reset: Vision\./);
  });
  // The role goes bad only AFTER the person opened the row: the first press shows the new warning and sends nothing; the second press saves.
  const late = world();
  late.roles = { fast: 'flash-9b', smart: 'synth-27b', vision: 'nap-4b' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: late.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    assert.equal(d.q('[data-model="flash-9b"] [role="status"]'), null, 'nothing wrong yet');
    late.models = late.models.map((m) => (m.name === 'nap-4b' ? { ...m, missingFile: true, failed: true } : m));
    await d.click(button(d, 'Set role'));
    await d.settle(120);
    assert.equal(puts(d).length, 0, 'a reset the person has not been shown is not applied');
    assert.equal(d.q('[data-model="flash-9b"] [role="status"]').textContent, 'Setting this role also resets Vision to Automatic, because its model is gone.');
    await d.click(button(d, 'Set role'));
    await d.settle(120);
    assert.equal(puts(d).length, 1);
    assert.equal(puts(d)[0].body.vision, '');
  });
});

test('item 2: a Smart that cannot be sent is shown (with Set role off and the way to Settings) as soon as the row opens, not only after pressing', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'retired-model' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    assert.match(d.q('[data-model="flash-9b"] [role="alert"]').textContent, /^Another role needs fixing first: Smart\./);
    assert.ok(off(button(d, 'Set role')));
    assert.ok(button(d, 'Open Engine settings'));
    await openRole(d, 'flash-9b', 'smart'); // making this model Smart is itself the fix
    assert.equal(d.q('[data-model="flash-9b"] [role="alert"]'), null);
    assert.ok(!off(button(d, 'Set role')));
  });
});

test('item 3: "Use it for" with a system model in an optional role says it will be reset before Set role, resets it, and a system model itself gets no "Use it for"', async () => {
  const st = world();
  st.models.push({ name: 'sys-1b', sizeGB: 1.1, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true, source: 'cache' });
  st.roles = { fast: 'flash-9b', smart: 'synth-27b', creative: 'sys-1b' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    const helpersBtn = d.q('button[aria-controls="v2-models-helpers-list"]');
    if (helpersBtn && helpersBtn.getAttribute('aria-expanded') === 'false') await d.click(helpersBtn);
    await d.click(d.q('[data-model="sys-1b"] > button'));
    assert.equal(d.q('[data-model="sys-1b"] select'), null, 'the server refuses a system model for every role, so it is not offered one');
    await d.click(d.q('[data-model="sys-1b"] > button'));
    await openRole(d, 'flash-9b', 'code');
    assert.equal(puts(d).length, 0);
    assert.equal(d.q('[data-model="flash-9b"] [role="status"]').textContent, 'Setting this role also resets Creative to Automatic, because its model is not a chat model.');
    await d.click(button(d, 'Set role'));
    await d.settle(120);
    assert.deepEqual(puts(d)[0].body, { fast: 'flash-9b', smart: 'synth-27b', code: 'flash-9b', creative: '', vision: '' });
    assert.match(d.text(), /flash-9b now answers as Code\. These roles named a model that is not a chat model and were reset: Creative\./);
  });
  // A Smart that holds one cannot be cleared: fix-first, with its own wording.
  const req = world();
  req.models.push({ name: 'sys-1b', sizeGB: 1.1, loaded: true, labels: [], maxContext: 8192, suggested: false, system: true, source: 'cache' });
  req.roles = { fast: 'flash-9b', smart: 'sys-1b' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: req.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    assert.match(d.q('[data-model="flash-9b"] [role="alert"]').textContent, /^Another role needs fixing first: Smart\. Its model is not a chat model/);
    assert.ok(off(button(d, 'Set role')));
    assert.ok(button(d, 'Open Engine settings'));
  });
});

// R2 (#3505, third follow-up): "Set role" goes off with aria-disabled, never the disabled attribute, so keyboard focus stays on it; its reason is linked.
test('R2: a blocked Set role is aria-disabled (not disabled), keeps focus, is linked to the reason with aria-describedby and sends nothing when pressed', async () => {
  const st = world();
  st.roles = { fast: 'flash-9b', smart: 'retired-model' };
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    const btn = button(d, 'Set role');
    const reason = d.q('[data-model="flash-9b"] [role="alert"]');
    assert.equal(btn.getAttribute('aria-disabled'), 'true');
    assert.equal(btn.hasAttribute('disabled'), false, 'not the disabled attribute: a disabled button drops focus to the page');
    assert.ok(reason.id, 'the reason has an id');
    assert.equal(btn.getAttribute('aria-describedby'), reason.id, 'the button is described by the reason');
    assert.match(d.w.document.getElementById(btn.getAttribute('aria-describedby')).textContent, /^Another role needs fixing first: Smart\./);
    await d.act(async () => { btn.focus(); });
    assert.equal(d.w.document.activeElement, btn, 'it can hold focus');
    await d.click(btn);
    assert.equal(puts(d).length, 0, 'pressing it sends nothing');
    assert.equal(d.w.document.activeElement, btn, 'and focus is still on it');
    // The block goes away when the person makes this model Smart: the button is plainly enabled again, with no leftover state.
    await openRole(d, 'flash-9b', 'smart');
    assert.equal(button(d, 'Set role').hasAttribute('aria-disabled'), false);
    assert.equal(button(d, 'Set role').hasAttribute('aria-describedby'), false, 'no message, nothing to describe it');
  });
});

test('R2: Set role keeps keyboard focus when it turns off after the press (the model now holds the role), and when a reason appears while it has focus', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    await openRole(d, 'flash-9b', 'code');
    const btn = button(d, 'Set role');
    await d.act(async () => { btn.focus(); });
    assert.equal(d.w.document.activeElement, btn);
    await d.click(btn);
    await d.settle(120);
    assert.equal(puts(d).length, 1);
    const after = button(d, 'Set role');
    assert.equal(after.getAttribute('aria-disabled'), 'true', 'this model now holds Code, so the button is off');
    assert.equal(after.hasAttribute('disabled'), false);
    assert.equal(d.w.document.activeElement, after, 'focus did not fall to the page');
    assert.equal(after, btn, 'the same element, so nothing re-mounted under the person’s focus');
    await d.click(after);
    assert.equal(puts(d).length, 1, 'pressing the off button again sends nothing');
  });
});

// R1 in the Engine page: the picker follows the server's chat-model rule. A sidecar-protected chat model gets "Use it for"; a model served elsewhere or
// without its file does not; embedding, reranking and system models do not.
test('R1: the Engine row offers "Use it for" by the server’s chat-model rule: sidecar-protected yes; served elsewhere, no file, system, embedding label or embed name no', async () => {
  const st = world();
  const base = { sizeGB: 1.1, loaded: false, maxContext: 8192, suggested: false, source: 'cache', labels: [] };
  st.models.push(
    { ...base, name: 'sidecar-chat', sidecarProtected: true },
    { ...base, name: 'elsewhere-chat', servedElsewhere: true },
    { ...base, name: 'vec-labelled', labels: ['embedding'] },
    { ...base, name: 'my-embed-thing' },
    { ...base, name: 'sys-flagged', system: true },
  );
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    const helpersBtn = d.q('button[aria-controls="v2-models-helpers-list"]');
    if (helpersBtn && helpersBtn.getAttribute('aria-expanded') === 'false') await d.click(helpersBtn);
    const offered = async (name) => { await d.click(d.q(`[data-model="${name}"] > button`)); const yes = !!d.q(`[data-model="${name}"] select`); await d.click(d.q(`[data-model="${name}"] > button`)); return yes; };
    assert.equal(await offered('flash-9b'), true);
    assert.equal(await offered('sidecar-chat'), true, 'sidecar protection only stops it being unloaded');
    for (const name of ['elsewhere-chat', 'vec-labelled', 'my-embed-thing', 'sys-flagged']) assert.equal(await offered(name), false, name);
  });
});

// ---------- Get a model ----------

const field = (d) => d.q('[data-hub-search]');
const submitField = (d) => d.act(async () => { field(d).form.dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
async function paste(d, text) { await d.setValue(field(d), text); await submitField(d); await d.settle(120); }
const quantRow = (d, quant) => d.q(`[data-quant-row="${quant}"]`);
const radio = (d, quant) => quantRow(d, quant).querySelector('input[type="radio"]');
async function approve(d, quant) {
  await d.click(quantRow(d, quant).querySelector('[data-quant-download]'));
  await d.waitFor(() => d.q('[data-approve-where]') && /\/models/.test(d.q('[data-approve-where]').textContent), { what: 'the approve dialog' });
}
const confirmDownload = async (d) => {
  const extra = d.q('[data-approve-untrusted-confirm]');
  if (extra) {
    assert.equal(d.q('[data-approve-confirm]').disabled, true, 'unverified pasted link requires second yes');
    await d.click(extra);
  }
  await d.click(d.q('[data-approve-confirm]'));
  await d.settle(150);
};
const queued = (d) => d.requests.filter((r) => r.url === '/api/model-manager/downloads' && r.method === 'POST');

test('Get a model: a Hugging Face link shows the files with size, quant and fit before anything downloads; the pasted quant is preselected', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    assert.ok(d.q('[data-engine-get-panel]'), 'Get a model panel opened inline for #/engine/get');
    await paste(d, 'https://huggingface.co/owner/model-8B-GGUF');
    assert.equal(d.requests.filter((r) => r.url.startsWith('/api/model-manager/search/repo?repo=owner%2Fmodel-8B-GGUF')).length, 1);
    assert.equal(d.qa('[data-quant-row]').length, 3, 'the vision projector is not offered on its own');
    assert.match(quantRow(d, 'Q4_K_M').textContent, /Q4_K_M[\s\S]*5\.0 GB[\s\S]*Not checked yet[\s\S]*No memory reading for the engine machine/);
    assert.match(quantRow(d, 'BF16').textContent, /BF16[\s\S]*16\.4 GB[\s\S]*2 parts[\s\S]*Not checked yet/);
    assert.ok(radio(d, 'Q4_K_M').checked, 'the file that fits is suggested');
    assert.equal(queued(d).length, 0, 'nothing downloaded yet');
    // The id form with a tag preselects that quant.
    await paste(d, 'owner/model-8B-GGUF:Q8_0');
    assert.ok(radio(d, 'Q8_0').checked);
    assert.equal(quantRow(d, 'Q8_0').hasAttribute('data-wanted'), true);
    // A quant the repository does not have says so instead of silently claiming it.
    await paste(d, 'owner/model-8B-GGUF:Q2_K');
    assert.match(d.text(), /Q2_K is not in this repository/);
  });
});

test('Get a model: Download asks first, sends the model service\'s own body (no placement on a server that cannot plan one), says it is queued and shows the progress list', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await paste(d, 'owner/model-8B-GGUF:Q8_0');
    await approve(d, 'Q8_0');
    assert.match(d.q('[data-approve-download]').textContent, /Size: 8\.7 GB[\s\S]*200\.0 GB free there/);
    assert.equal(d.q('[data-approve-mode]'), null);
    assert.equal(queued(d).length, 0, 'nothing before the OK');
    await confirmDownload(d);
    assert.deepEqual(queued(d)[0].body, { repo: 'owner/model-8B-GGUF', path: 'model-8B-Q8_0.gguf', target: '' });
    assert.match(d.text(), /model-8B-Q8_0\.gguf is queued\. Its progress shows below\./);
    assert.match(d.text(), /model-8B-Q8_0\.gguf[\s\S]*Queued|Queued[\s\S]*model-8B-Q8_0\.gguf/);
    assert.ok(quantRow(d, 'BF16'), 'the file list stays open for another one');
    // A split file goes by its shard base.
    await approve(d, 'BF16');
    await confirmDownload(d);
    assert.deepEqual(queued(d)[1].body, { repo: 'owner/model-8B-GGUF', shardBase: 'BF16/model-8B-BF16', target: '' });
  });
});

test('Get a model: bad links, an unknown repository and a file too big for the disk are plain sentences; nothing is downloaded', async () => {
  const st = world({ free: 6e9 });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await paste(d, 'https://huggingface.co/a/b/blob/main/README.md');
    assert.match(d.q('[role="alert"]').textContent, /not a GGUF model file/);
    assert.equal(field(d).getAttribute('aria-invalid'), 'true');
    assert.equal(d.requests.some((r) => r.url.startsWith('/api/model-manager/search')), false, 'no lookup for a bad link');
    await paste(d, 'nobody/nothing');
    assert.match(d.q('[role="alert"]').textContent, /Hugging Face did not find nobody\/nothing, or it is private/);
    assert.doesNotMatch(d.text(), /404 Client Error/);
    await paste(d, 'owner/model-8B-GGUF:Q8_0');
    await d.click(quantRow(d, 'Q8_0').querySelector('[data-quant-download]'));
    await d.waitFor(() => d.q('[data-approve-no-room]'), { what: 'no room' });
    assert.match(d.q('[data-approve-no-room]').textContent, /Not enough room: the models disk has 6\.0 GB free/);
    assert.equal(d.q('[data-approve-confirm]').disabled, true);
    assert.equal(queued(d).length, 0);
  });
});

test('Get a model: a direct https .gguf link opens the approve dialog (size once it starts) and is queued as a URL download', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await paste(d, 'https://example.org/models/tiny-Q4_0.gguf');
    assert.match(d.q('[data-approve-download]').textContent, /Download tiny-Q4_0\.gguf\?[\s\S]*From example\.org/);
    await confirmDownload(d);
    assert.deepEqual(queued(d)[0].body, { url: 'https://example.org/models/tiny-Q4_0.gguf', filename: 'tiny-Q4_0.gguf', target: '' });
    assert.equal(field(d).value, '', 'the field is cleared for the next one');
  });
});

// ---------- Connections: cloud accounts ----------

const card = (d, id) => d.q(`[data-account="${id}"]`);

test('Connections: one card per cloud account; not connected shows Connect with API key and a link to get a key', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    await page(d);
    assert.deepEqual(d.qa('[data-account]').map((c) => c.getAttribute('data-account')), ['anthropic', 'openai', 'google', 'openrouter']);
    const a = card(d, 'anthropic');
    assert.match(a.textContent, /Anthropic[\s\S]*Not connected/);
    assert.ok(a.querySelector('button[aria-label="Connect Anthropic with an API key"]'));
    assert.equal(a.querySelector('a').getAttribute('href'), 'https://console.anthropic.com/settings/keys');
    assert.equal(a.querySelector('a').getAttribute('rel'), 'noopener noreferrer');
    assert.equal(a.querySelector('button[aria-label="Disconnect Anthropic"]'), null);
  });
});

// #167: where `-webkit-text-security` is not drawn (older Firefox) the CSS mask does nothing, so the box becomes a real password box.
const openKeyBox = async (d, supports) => {
  global.CSS = { ...global.CSS, supports };
  await page(d);
  await d.click(card(d, 'anthropic').querySelector('button[aria-label="Connect Anthropic with an API key"]'));
  return card(d, 'anthropic').querySelector('input[name="provider-key"]');
};
const noValueInAria = (el, value) => {
  for (const a of el.getAttributeNames()) if (/^aria-/.test(a)) assert.ok(!el.getAttribute(a).includes(value), `${a} must not hold the key`);
  assert.ok(!el.hasAttribute('aria-valuetext'));
};

test('Secret key box: where text-security is supported it stays a masked text box, and the key never reaches aria attributes', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    const key = await openKeyBox(d, (p, v) => p === '-webkit-text-security' && v === 'disc');
    assert.equal(key.getAttribute('type'), 'text');
    assert.equal(key.getAttribute('autocomplete'), 'off');
    assert.match(key.getAttribute('style'), /text-security:\s*disc/);
    assert.equal(key.getAttribute('data-mask'), 'css');
    await d.setValue(key, 'sk-ant-secret-WXYZ');
    const now = card(d, 'anthropic').querySelector('input[name="provider-key"]');
    noValueInAria(now, 'sk-ant-secret-WXYZ');
    assert.equal(now.getAttribute('aria-description'), 'Secret key, hidden on screen.', 'the hint does not claim screen readers stay silent');
    assert.ok(!now.hasAttribute('aria-label'));
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Show key"]'));
    const shown = card(d, 'anthropic').querySelector('input[name="provider-key"]');
    assert.equal(shown.getAttribute('type'), 'text');
    assert.equal(shown.getAttribute('style') || '', '', 'Show key drops the CSS mask');
    assert.equal(shown.getAttribute('data-masked'), 'false');
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Hide key"]'));
    const hidden = card(d, 'anthropic').querySelector('input[name="provider-key"]');
    assert.equal(hidden.getAttribute('type'), 'text', 'still never a password box where the mask works');
    assert.match(hidden.getAttribute('style'), /text-security:\s*disc/, 'masked again');
  });
});

test('Secret key box: where text-security is unsupported it falls back to type=password, still without the key in aria attributes', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    const key = await openKeyBox(d, () => false);
    assert.equal(key.getAttribute('type'), 'password');
    assert.equal(key.getAttribute('autocomplete'), 'off');
    assert.equal(key.getAttribute('name'), 'provider-key');
    assert.ok(key.hasAttribute('data-1p-ignore'));
    assert.equal(key.getAttribute('data-lpignore'), 'true');
    assert.ok(key.hasAttribute('data-bwignore'));
    assert.equal(key.getAttribute('data-mask'), 'password');
    assert.ok(!(key.getAttribute('style') || '').includes('text-security'));
    await d.setValue(key, 'sk-ant-secret-WXYZ');
    const now = card(d, 'anthropic').querySelector('input[name="provider-key"]');
    noValueInAria(now, 'sk-ant-secret-WXYZ');
    assert.ok(now.getAttribute('aria-description'));
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Show key"]'));
    assert.equal(card(d, 'anthropic').querySelector('input[name="provider-key"]').getAttribute('type'), 'text', 'Show key reveals it');
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Hide key"]'));
    assert.equal(card(d, 'anthropic').querySelector('input[name="provider-key"]').getAttribute('type'), 'password');
  });
});

test('Connections: entering an API key tests it, then saves it; the key leaves the page and is never kept in the browser', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    await page(d);
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Connect Anthropic with an API key"]'));
    const key = card(d, 'anthropic').querySelector('input[name="provider-key"]');
    assert.ok(key, 'a box for the key');
    assert.notEqual(key.getAttribute('type'), 'password', 'iOS would offer the site login on a password box');
    assert.equal(key.getAttribute('autocomplete'), 'off');
    assert.doesNotMatch(key.getAttribute('name'), /password/i);
    assert.match(key.getAttribute('style'), /text-security:\s*disc/);
    const toggle = card(d, 'anthropic').querySelector('button[aria-label="Show key"]');
    assert.ok(!toggle.hasAttribute('aria-pressed'), 'the changing label alone says the state (no pressed "Hide key")');
    await d.click(toggle);
    assert.equal(card(d, 'anthropic').querySelector('input[name="provider-key"]').getAttribute('style') || '', '', 'unmasked');
    assert.ok(!card(d, 'anthropic').querySelector('button[aria-label="Hide key"]').hasAttribute('aria-pressed'));
    await d.click(card(d, 'anthropic').querySelector('button[aria-label="Hide key"]'));
    assert.match(card(d, 'anthropic').querySelector('input[name="provider-key"]').getAttribute('style'), /text-security:\s*disc/, 'masked again');
    await d.setValue(key, 'sk-ant-secret-WXYZ');
    await d.click(button(d, 'Check and connect'));
    await d.settle(150);
    const urls = d.requests.filter((r) => r.method === 'POST' && r.url.startsWith('/api/providers')).map((r) => r.url);
    assert.deepEqual(urls, ['/api/providers', '/api/providers/test'], 'kept first, then tested by its own id');
    assert.deepEqual(d.requests.find((r) => r.url === '/api/providers/test').body, { baseUrl: 'https://api.anthropic.com/v1/', apiKey: 'sk-ant-secret-WXYZ', providerId: 'p1', kind: 'anthropic' });
    assert.equal(d.requests.find((r) => r.url === '/api/providers' && r.method === 'POST').body.label, 'Anthropic');
    assert.match(card(d, 'anthropic').textContent, /Connected[\s\S]*Signed in with key ••••WXYZ/);
    assert.match(d.text(), /Anthropic is connected/);
    assert.doesNotMatch(d.text(), /sk-ant-secret/);
    assert.equal(JSON.stringify({ ...d.w.localStorage }).includes('sk-ant'), false);
    assert.equal(JSON.stringify({ ...d.w.sessionStorage }).includes('sk-ant'), false);
  });
  const refused = world({ testRefuses: true });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: refused.handler }, async (d) => {
    await page(d);
    await d.click(card(d, 'openai').querySelector('button[aria-label="Connect OpenAI with an API key"]'));
    await d.setValue(card(d, 'openai').querySelector('input[name="provider-key"]'), 'sk-bad');
    await d.click(button(d, 'Check and connect'));
    await d.settle(150);
    assert.ok(card(d, 'openai').querySelector('[role="alert"]'));
    assert.doesNotMatch(d.text(), /\/srv|Error: 401/);
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/providers/p1'], 'the row kept for the test is taken out again after a refused test');
    assert.deepEqual(refused.providers, [], 'nothing is left behind');
  });
  // The removal fails as well: the card says it was saved and the list reloads, so the row shows and a second try cannot quietly add another.
  const stuck = world({ testRefuses: true, failDelete: true });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: stuck.handler }, async (d) => {
    await page(d);
    await d.click(card(d, 'openai').querySelector('button[aria-label="Connect OpenAI with an API key"]'));
    await d.setValue(card(d, 'openai').querySelector('input[name="provider-key"]'), 'sk-bad');
    await d.click(button(d, 'Check and connect'));
    await d.settle(150);
    assert.match(card(d, 'openai').querySelector('[role="alert"]').textContent, /It was saved, but the test failed and it could not be taken out again\. Remove it from the list/);
    assert.equal(stuck.providers.length, 1, 'the row is still saved');
    assert.match(card(d, 'openai').textContent, /Signed in with key/, 'and the list shows it (reloaded)');
  });
});

test('Connections: a connected account shows the roles it answers and Disconnect confirms before forgetting the key', async () => {
  const st = world({ providers: [{ id: 'p9', label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', apiKeyMasked: '••••abcd' }], routing: { enabled: true, mode: 'hybrid', cloud: { providerId: 'p9', fast: '', smart: 'claude-x', code: 'claude-x' } } });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    await page(d);
    const a = card(d, 'anthropic');
    assert.match(a.textContent, /Connected[\s\S]*Signed in with key ••••abcd/);
    assert.match(a.textContent, /Answers: Smart \(claude-x\), Code \(claude-x\)/);
    assert.match(card(d, 'openai').textContent, /Not connected/);
    await d.click(a.querySelector('button[aria-label="Disconnect Anthropic"]'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Disconnect Anthropic\?/);
    assert.equal(d.requests.some((r) => r.method === 'DELETE'), false, 'nothing sent before the confirm');
    await d.click(dialogButton(d, 'Disconnect'));
    await d.settle(150);
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/providers/p9']);
    assert.match(card(d, 'anthropic').textContent, /Not connected/);
    assert.match(d.text(), /Anthropic was disconnected and its key forgotten/);
  });
});

test('Connections: another engine address is added through the service form (saved, then tested by its id) and listed apart from the account cards', async () => {
  const st = world({ providers: [{ id: 'p9', label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', apiKeyMasked: '••••abcd' }] });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    await page(d);
    const other = d.qa('section').find((s) => /Other services and engine addresses/.test(s.querySelector('h3')?.textContent || ''));
    assert.ok(other);
    assert.doesNotMatch(other.textContent, /Anthropic/, 'an account card is not listed twice');
    await d.click(button(d, 'Add a service or engine address'));
    const input = (label) => [...d.qa('form label')].find((l) => l.textContent.startsWith(label))?.querySelector('input');
    await d.setValue(input('Name'), 'Second llama');
    await d.setValue(input('Web address of the service'), 'http://10.0.0.2:8080/v1');
    await d.click(button(d, 'Connect this service'));
    await d.settle(150);
    assert.deepEqual(d.requests.filter((r) => r.method === 'POST' && r.url.startsWith('/api/providers')).map((r) => r.url), ['/api/providers', '/api/providers/test']);
    assert.match(d.text(), /Second llama/);
    // Machines and who answers what are on the same page.
    assert.match(d.text(), /MODELHOST/);
    assert.match(d.text(), /Who answers what/);
    assert.match(d.text(), /embed-small/);
  });
});

// ---------- Council review fixes (2026-12-01) ----------

test('paste reader: a direct link with a sign-in, or whose decoded file name is not one plain name, is refused; the host comes back', async () => {
  const { parseModelPaste } = await server.ssrLoadModule('/src/v2/data/hf-paste.ts');
  const reason = (v) => parseModelPaste(v).reason;
  assert.equal(reason('https://user:pass@example.org/x.gguf'), 'credentials');
  assert.equal(reason('https://token@example.org/x.gguf'), 'credentials');
  assert.equal(reason('https://user:pass@huggingface.co/a/b'), 'credentials');
  // The decoded name must match an allowlist; a name a second decode would change (double-encoded) is refused too.
  for (const bad of ['a%2Fb.gguf', 'a%252Fb.gguf', 'a%5Cb.gguf', 'a\uFF0Fb.gguf', 'a\u2215b.gguf', 'C:x.gguf', '.hidden.gguf', '%2E%2E.gguf', 'x..y.gguf', 'a%00b.gguf', 'a%0Ab.gguf', 'a%7Fb.gguf', 'tiny%20Q4.gguf', '-x.gguf', 'a%2525.gguf']) {
    assert.equal(reason(`https://example.org/m/${bad}`), 'badFile', bad);
  }
  assert.notEqual(parseModelPaste('https://example.org/m/x.gguf.').kind, 'url', 'a trailing dot is refused');
  assert.deepEqual(parseModelPaste('https://cdn.example.org:8443/m/Tiny-3B.Q4_K_M+v2.gguf'), { kind: 'url', url: 'https://cdn.example.org:8443/m/Tiny-3B.Q4_K_M+v2.gguf', filename: 'Tiny-3B.Q4_K_M+v2.gguf', host: 'cdn.example.org' });
});

test('Get a model: the confirm for a direct link names the host it downloads from; refused links say why in plain words', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await paste(d, 'https://files.example.net/models/tiny-Q4_0.gguf');
    assert.equal(d.q('[data-approve-from]').textContent, 'From files.example.net');
    await d.click(dialogButton(d, 'Cancel'));
    await paste(d, 'https://me:secret@files.example.net/models/tiny-Q4_0.gguf');
    assert.match(d.q('[role="alert"]').textContent, /user name or password/);
    assert.doesNotMatch(d.text(), /secret@/);
    await paste(d, 'https://files.example.net/models/..%2Fetc.gguf');
    assert.match(d.q('[role="alert"]').textContent, /file name in that link cannot be used/);
    assert.equal(queued(d).length, 0);
  });
});

test('Get a model: the hub limiting requests or not answering is not reported as "not found"', async () => {
  const st = world({ hub: { 'busy/repo': { repo: 'busy/repo', groups: [], error: '429 Client Error: Too Many Requests' }, 'down/repo': { repo: 'down/repo', groups: [], error: 'ConnectionError: Max retries exceeded' }, 'gone/repo': { repo: 'gone/repo', groups: [], error: '401 Client Error: Repository Not Found' } } });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    for (const [repo, want] of [['busy/repo', /limiting requests right now/], ['down/repo', /Could not reach Hugging Face right now/], ['gone/repo', /did not find gone\/repo, or it is private/]]) {
      await paste(d, repo);
      assert.match(d.q(`[data-hub-result="${repo}"] [role="alert"]`).textContent, want, repo);
    }
    assert.doesNotMatch(d.text(), /Client Error|ConnectionError/);
  });
});

test('Get a model: only the newest lookup answers, even when an older one comes back later', async () => {
  const slow = { repo: 'slow/one', groups: [{ shardBase: '', shards: null, bytes: 1e9, quant: 'Q2_K', projector: false, files: [{ path: 'slow-Q2_K.gguf', bytes: 1e9 }], fit: [] }] };
  const st = world({ hub: { 'slow/one': slow }, delays: { 'GET /api/model-manager/search/repo?repo=slow%2Fone': 400 } });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await d.setValue(field(d), 'slow/one');
    await submitField(d);
    await d.settle(20);
    await paste(d, 'owner/model-8B-GGUF');
    assert.ok(quantRow(d, 'Q4_K_M'));
    await d.settle(500); // the older answer arrives now
    assert.deepEqual(d.qa('[data-hub-result]').map((n) => n.getAttribute('data-hub-result')), ['owner/model-8B-GGUF']);
    assert.equal(quantRow(d, 'Q2_K'), null);
  });
});

test('Get a model: the "not in this repository" warning follows what was pasted, not the file picked; the fit chip is not hidden on phones', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await paste(d, 'owner/model-8B-GGUF:Q8_0');
    assert.doesNotMatch(d.text(), /not in this repository/);
    await d.click(radio(d, 'Q4_K_M'));
    assert.ok(radio(d, 'Q4_K_M').checked);
    assert.doesNotMatch(d.text(), /not in this repository/, 'picking another file does not claim the pasted one is missing');
    await paste(d, 'owner/model-8B-GGUF:Q2_K');
    assert.match(d.text(), /Q2_K is not in this repository/);
    await d.click(radio(d, 'Q8_0'));
    assert.match(d.text(), /Q2_K is not in this repository/, 'still missing after a pick');
    const chip = quantRow(d, 'BF16').querySelector('[data-fit-chip]');
    assert.equal(chip.textContent, 'Not checked yet');
    assert.doesNotMatch(chip.className, /(^|\s)hidden(\s|$)/, 'not hidden below the sm breakpoint');
  });
});

test('Downloads: a download that finished while nobody watched is set up once, only when the folder still has its file without settings', async () => {
  const jobs = () => [
    { id: 'j1', repo: 'a/b', filename: 'Fresh-Q4_K_M.gguf', status: 'done', pct: 100 },
    { id: 'j2', repo: 'a/c', filename: 'flash-9b.gguf', status: 'done', pct: 100 },
    { id: 'j3', repo: 'a/d', filename: 'mmproj-F16.gguf', status: 'done', pct: 100 },
    // Downloaded, set up, then deleted later: no longer listed and not in the folder scan. It must not be set up again on every visit.
    { id: 'j4', repo: 'a/e', filename: 'Deleted-Q4_K_M.gguf', status: 'done', pct: 100 },
  ];
  const st = world({ jobs: jobs(), unregistered: ['Fresh-Q4_K_M', 'mmproj-F16'] });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    await d.settle(150);
    assert.deepEqual(st.setUps, ['Fresh-Q4_K_M'], 'only the file the scan lists without settings, and no vision projector');
    assert.ok(d.requests.some((r) => r.url === '/api/models/presets/reload' && r.method === 'POST'));
    assert.match(d.text(), /Fresh-Q4_K_M\.gguf finished downloading and is ready to use/);
    await d.settle(150);
    assert.deepEqual(st.setUps, ['Fresh-Q4_K_M'], 'once');
  });
  // A later visit: nothing is unregistered any more (Fresh was set up, Deleted is gone), so nothing is posted.
  const again = world({ jobs: jobs(), unregistered: [] });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: again.handler }, async (d) => {
    await page(d);
    await d.settle(150);
    assert.deepEqual(again.setUps, []);
    assert.equal(d.requests.some((r) => r.url.endsWith('/safe-defaults')), false);
  });
  // A scan that cannot be read sets nothing up.
  const blind = world({ jobs: jobs(), unregistered: ['Fresh-Q4_K_M'], sectionsFail: true });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: blind.handler }, async (d) => {
    await page(d);
    await d.settle(150);
    assert.deepEqual(blind.setUps, []);
  });
});

test('Downloads: queueing a new download re-reads the list without remounting it; a watched download that finished is set up', async () => {
  const st = world({ jobs: [{ id: 'j1', repo: 'a/b', filename: 'Watched-Q4_K_M.gguf', status: 'downloading', pct: 40 }] });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    const list = d.qa('h2').find((h) => h.textContent === 'Downloads').parentElement;
    assert.match(list.textContent, /Watched-Q4_K_M\.gguf[\s\S]*40%/);
    st.jobs[0] = { ...st.jobs[0], status: 'done', pct: 100 };
    st.unregistered.push('Watched-Q4_K_M');
    await paste(d, 'owner/model-8B-GGUF:Q8_0');
    await approve(d, 'Q8_0');
    await confirmDownload(d);
    await d.settle(50);
    assert.ok(list.isConnected, 'the same list element: nothing was remounted');
    assert.equal(d.qa('h2').find((h) => h.textContent === 'Downloads').parentElement, list);
    assert.deepEqual(st.setUps, ['Watched-Q4_K_M']);
    assert.match(list.textContent, /Watched-Q4_K_M\.gguf finished downloading and is ready to use/);
    assert.match(list.textContent, /model-8B-Q8_0\.gguf[\s\S]*Queued/);
  });
});

test('Downloads: cancelling a running download asks first; Keep downloading sends nothing', async () => {
  const st = world({ jobs: [{ id: 'j1', repo: 'a/b', filename: 'Big-Q8_0.gguf', status: 'downloading', pct: 10 }] });
  await withDom(server, { role: 'admin', hash: '#/engine/get', handler: st.handler }, async (d) => {
    await page(d);
    const cancels = () => d.requests.filter((r) => r.url.endsWith('/cancel')).length;
    await d.click(d.q('button[aria-label="Cancel Big-Q8_0.gguf"]'));
    assert.match(d.q('[role="alertdialog"]').textContent, /Cancel the download of Big-Q8_0\.gguf\?/);
    assert.equal(cancels(), 0, 'nothing sent before the confirm');
    await d.click(dialogButton(d, 'Keep downloading'));
    await d.settle();
    assert.equal(cancels(), 0);
    await d.click(d.q('button[aria-label="Cancel Big-Q8_0.gguf"]'));
    await d.click(dialogButton(d, 'Cancel download'));
    await d.settle(150);
    assert.deepEqual(d.requests.filter((r) => r.url.endsWith('/cancel')).map((r) => r.url), ['/api/model-manager/downloads/j1/cancel']);
  });
});

test('Auto-tune: a picker of chat models only (never the embedding helper), Smart first; the status follows the pick', async () => {
  const st = world({ models: [
    { name: 'embed-small', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, sidecarProtected: true },
    { name: 'rerank-x', sizeGB: 0.3, loaded: true, labels: ['reranker'], maxContext: 8192, suggested: false },
    ...MODELS(),
  ] });
  await withDom(server, { role: 'admin', hash: '#/engine/autotune', handler: st.handler }, async (d) => {
    await page(d);
    const select = [...d.qa('label')].find((l) => l.textContent.startsWith('Model to tune')).querySelector('select');
    assert.deepEqual([...select.options].map((o) => o.value), ['synth-27b', 'flash-9b', 'nap-4b']);
    assert.equal(select.value, 'synth-27b', 'Smart\'s model first');
    const asked = () => d.requests.filter((r) => r.url.startsWith('/api/models/autotune?model=')).map((r) => decodeURIComponent(r.url.split('=')[1]));
    assert.deepEqual(asked(), ['synth-27b']);
    await d.act(async () => {
      Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(select, 'flash-9b');
      select.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    });
    await d.settle(120);
    assert.equal(asked().at(-1), 'flash-9b');
    assert.match(d.text(), /Auto-tune · flash-9b/);
  });
});

test('L43 unified Models & connections page: zero 8-tab bar, no orphan aria-controls, all capabilities reachable in one page', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: st.handler }, async (d) => {
    await page(d);
    assert.equal(d.qa('[role="tab"], [role="tablist"], [role="tabpanel"]').length, 0);
    for (const el of d.qa('[aria-controls]')) assert.ok(d.w.document.getElementById(el.getAttribute('aria-controls')), el.outerHTML);
    assert.equal(d.q('[data-engine-pill-tabs]'), null, 'old 8-tab pill bar removed');
    assert.equal(d.qa('[data-more]').length, 0, 'old More sub-tab strip removed');
    assert.ok(d.q('[data-engine-section="models"]'), 'Models section directly visible');
    assert.ok(d.q('[data-engine-section="connections"]'), 'Connections section directly visible');
    assert.ok(d.q('[data-engine-toggle="get"]'), 'Get a model reachable inline');
    assert.ok(d.q('[data-engine-toggle="autotune"]'), 'Auto-tune reachable in disclosure');
    assert.ok(d.q('[data-engine-toggle="memory"]'), 'Memory & idle reachable in disclosure');
    assert.ok(d.q('[data-engine-toggle="usage"]'), 'Usage reachable in disclosure');
  });
});

test('Connections: two providers on one host are both visible; the card shows the one this person can change, the list keeps the other removable', async () => {
  const providers = () => [
    { id: 'p1', label: 'Team OpenRouter', baseUrl: 'https://openrouter.ai/api/v1', apiKeyMasked: '••••aaaa', shared: true },
    { id: 'p2', label: 'My OpenRouter', baseUrl: 'https://openrouter.ai/api/v1', apiKeyMasked: '••••bbbb' },
  ];
  const other = (d) => d.qa('section').find((s) => /Other services and engine addresses/.test(s.querySelector('h3')?.textContent || ''));
  // A member: the card is their own key (changeable); the administrator's shared one is still listed (the server keeps it theirs).
  const member = world({ providers: providers() });
  await withDom(server, { role: 'member', hash: '#/engine/connections', handler: member.handler }, async (d) => {
    await page(d);
    assert.match(card(d, 'openrouter').textContent, /••••bbbb/);
    assert.ok(card(d, 'openrouter').querySelector('button[aria-label="Disconnect OpenRouter"]'));
    assert.match(other(d).textContent, /Team OpenRouter/);
    assert.doesNotMatch(other(d).textContent, /My OpenRouter/);
  });
  // An administrator can change both: the card takes the first, the list keeps the second with its Remove button.
  const admin = world({ providers: providers() });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: admin.handler }, async (d) => {
    await page(d);
    assert.match(card(d, 'openrouter').textContent, /••••aaaa/);
    assert.match(other(d).textContent, /My OpenRouter/);
    await d.click(d.q('button[aria-label="Remove My OpenRouter"]'));
    await d.click(dialogButton(d, 'Remove'));
    await d.settle(150);
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/providers/p2']);
    await d.click(card(d, 'openrouter').querySelector('button[aria-label="Disconnect OpenRouter"]'));
    await d.click(dialogButton(d, 'Disconnect'));
    await d.settle(150);
    assert.deepEqual(d.requests.filter((r) => r.method === 'DELETE').map((r) => r.url), ['/api/providers/p2', '/api/providers/p1']);
    assert.match(card(d, 'openrouter').textContent, /Not connected/);
  });
});

test('Connections: an account card changes its default model and memory size (as the old Settings editor did); an empty key box keeps the key', async () => {
  const st = world({ providers: [{ id: 'p9', label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', apiKeyMasked: '••••abcd', defaultModel: 'claude-x', contextTokens: 100000 }] });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: st.handler }, async (d) => {
    await page(d);
    const a = () => card(d, 'anthropic');
    assert.match(a().textContent, /Model: claude-x · Memory: 100,000 tokens/);
    await d.click(a().querySelector('button[aria-label="Change Anthropic"]'));
    const input = (label) => [...a().querySelectorAll('label')].find((l) => l.textContent.startsWith(label))?.querySelector('input');
    const key = a().querySelector('input[name="provider-key"]');
    assert.equal(key.getAttribute('autocomplete'), 'off');
    assert.equal(key.getAttribute('data-lpignore'), 'true');
    assert.ok(key.hasAttribute('data-1p-ignore'));
    assert.equal(input('Model to use').value, 'claude-x');
    assert.equal(input('Context length').value, '100000');
    await d.setValue(input('Model to use'), 'claude-y');
    await d.setValue(input('Context length'), '12');
    await d.click(button(d, 'Save changes'));
    assert.match(a().querySelector('[role="alert"]').textContent, /2,048/, 'a size out of range is refused before sending');
    await d.setValue(input('Context length'), '200000');
    await d.click(button(d, 'Save changes'));
    await d.settle(150);
    assert.equal(d.requests.some((r) => r.url === '/api/providers/test'), false, 'no new key, so no new test');
    assert.deepEqual(d.requests.find((r) => r.method === 'PUT').body, { label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', defaultModel: 'claude-y', contextTokens: 200000, kind: 'anthropic' });
    assert.match(a().textContent, /Model: claude-y · Memory: 200,000 tokens/);
    assert.match(a().textContent, /Anthropic was saved/);
    // A new key is tested first, then saved with the rest.
    await d.click(a().querySelector('button[aria-label="Change Anthropic"]'));
    await d.setValue(a().querySelector('input[name="provider-key"]'), 'sk-ant-new-WXYZ');
    await d.click(button(d, 'Save changes'));
    await d.settle(150);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/providers/test').body, { baseUrl: 'https://api.anthropic.com/v1', apiKey: 'sk-ant-new-WXYZ', providerId: 'p9', kind: 'anthropic' });
    assert.equal(d.requests.filter((r) => r.method === 'PUT').at(-1).body.apiKey, 'sk-ant-new-WXYZ');
    assert.match(a().textContent, /••••WXYZ/);
  });
});

test('Who answers what: a role cloud routing sends to an account says so with local fallback, and a local model that is not on this server is marked', async () => {
  const providers = [{ id: 'p9', label: 'Anthropic', baseUrl: 'https://api.anthropic.com/v1', apiKeyMasked: '••••abcd' }];
  const row = (d, id) => d.q(`tr[data-service="${id}"]`).textContent;
  const hybrid = world({ providers, roles: { fast: 'ghost-1b', smart: 'synth-27b' }, routing: { enabled: true, mode: 'hybrid', cloud: { providerId: 'p9', fast: '', smart: 'claude-x', code: '' } } });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: hybrid.handler }, async (d) => {
    await page(d);
    await d.settle(120);
    assert.match(row(d, 'chatSmart'), /claude-x[\s\S]*else: synth-27b on Primary host[\s\S]*Anthropic \(cloud\), local for private messages/);
    assert.match(row(d, 'chatFast'), /ghost-1b[\s\S]*Not on this server[\s\S]*Primary host/);
    assert.doesNotMatch(row(d, 'chatFast'), /This server/);
    assert.match(row(d, 'embedding'), /embed-small[\s\S]*MODELHOST/);
    assert.doesNotMatch(row(d, 'embedding'), /Not on this server/, 'another machine\'s model is not checked against this list');
    assert.match(d.text(), /follow your cloud routing/);
  });
  const cloud = world({ providers, routing: { enabled: true, mode: 'cloud', cloud: { providerId: 'p9', fast: 'claude-f', smart: 'claude-x', code: '' } } });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: cloud.handler }, async (d) => {
    await page(d);
    await d.settle(120);
    assert.match(row(d, 'chatFast'), /claude-f[\s\S]*else: flash-9b on Primary host[\s\S]*Anthropic \(cloud\)/);
    assert.doesNotMatch(row(d, 'chatFast'), /private messages/);
  });
  const local = world({ providers, routing: { enabled: true, mode: 'local', cloud: { providerId: 'p9', fast: 'claude-f', smart: 'claude-x', code: '' } } });
  await withDom(server, { role: 'admin', hash: '#/engine/connections', handler: local.handler }, async (d) => {
    await page(d);
    await d.settle(120);
    assert.match(row(d, 'chatSmart'), /synth-27b[\s\S]*Primary host/);
    assert.doesNotMatch(d.text(), /\(cloud\)/);
  });
});
