'use strict';
// F3 load and unload, F4 delete and clean up, F10 memory budget, idle unload and model-settings reload in v2's Engine > Models tab.
// jsdom through Vite SSR with a fetch stub that records every request and keeps the server's state between requests (not a real
// browser: no layout, no real focus handling; the layout is checked in real Chrome by qa/ screenshots).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = () => [
  { name: 'synth-27b', sizeGB: 17.1, loaded: true, labels: ['chatSmart'], maxContext: 131072, suggested: false, source: 'cache' },
  { name: 'flash-9b', sizeGB: 9.4, loaded: false, labels: ['chatFast'], maxContext: 65536, suggested: false, source: 'preset', canDelete: false },
  { name: 'gone-3b', sizeGB: null, loaded: false, failed: true, missingFile: true, labels: [], maxContext: null, suggested: false },
  { name: 'embed-small', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, sidecarProtected: true },
];
const FILES = [{ key: 'models/flash-9b.gguf', name: 'flash-9b.gguf', bytes: 9.4e9, sections: ['flash-9b', 'flash-9b-long'], modelId: 'flash-9b', projector: null }];

function world(over = {}) {
  const st = {
    models: MODELS(), budget: { budgetGib: 24, source: 'admin', defaultGib: 16, minGib: 4, maxGib: 96 }, idle: { seconds: 1800, source: 'setting', fallbackSeconds: null, defaultSeconds: 900, minSeconds: 60, maxSeconds: 86400, applied: true },
    unloadBusy: false, forceRefusal: null, canForce: true, failLoad: false, failDelete: null, deleteRefusal: null, pruneMode: 'ok', failBudgetRead: false, hideBudget: false, failBudgetSave: false, loadedAtReload: [], failFiles: false,
    ...over,
  };
  const handler = (rel, method, body) => {
    if (rel === '/api/models/installed') return st.models;
    if (rel === '/api/stats') return { up: true };
    if (rel === '/api/models/load' && method === 'POST') {
      if (st.failLoad) return json({ error: 'Error: engine at /srv/x.js:1', code: 'engine_busy' }, 503);
      st.models = st.models.map((m) => (m.name === body.name ? { ...m, loaded: true } : m)); return { ok: true };
    }
    if (rel === '/api/models/unload' && method === 'POST') {
      if (st.unloadBusy && !body.force) return json({ error: 'busy', code: 'model_in_use', canForce: st.canForce }, 409);
      if (body.force && st.forceRefusal === 'admin_required') return json({ error: 'Unloading a model in use is not set up on this server.', code: 'admin_required' }, 403);
      if (body.force && st.forceRefusal === 'model_in_use') return json({ error: 'busy', code: 'model_in_use' }, 409);
      st.models = st.models.map((m) => (m.name === body.name ? { ...m, loaded: false } : m)); return { ok: true };
    }
    if (rel === '/api/models/delete' && method === 'POST') {
      if (st.deleteRefusal) return json({ error: 'refused', errorId: st.deleteRefusal }, 409);
      if (st.failDelete) return json({ error: st.failDelete }, 500);
      st.models = st.models.filter((m) => m.name !== body.name); return { ok: true, rolesCleared: ['smart'] };
    }
    if (rel === '/api/model-manager/models' && method === 'GET') return st.failFiles ? json({ error: 'x' }, 500) : { models: FILES, unregistered: [] };
    if (rel === '/api/model-manager/models/delete' && method === 'POST') { st.models = st.models.filter((m) => m.name !== 'flash-9b'); return { results: [{ ok: true, message: 'ok' }], rolesCleared: [] }; }
    if (rel === '/api/model-manager/sections' && method === 'GET') return { revision: 'r0' };
    let m;
    if ((m = /^\/api\/model-manager\/sections\/([^/?]+)\?baseRevision=(\w+)$/.exec(rel)) && method === 'DELETE') return { revision: `${m[2]}x` };
    if (rel === '/api/models/prune-missing' && method === 'POST') {
      if (st.pruneMode === 'untrusted') return json({ error: 'x', code: 'scanUntrusted' }, 409);
      if (st.pruneMode === 'none') return { removed: [], kept: ['gone-3b'] };
      st.models = st.models.filter((x) => !x.missingFile); return { removed: ['gone-3b'], kept: [] };
    }
    if (rel === '/api/models/inference-budget' && method === 'GET') return st.hideBudget ? json({}, 404) : st.failBudgetRead ? json({ error: 'HTTP 500 /api/x' }, 500) : st.budget;
    if (rel === '/api/models/inference-budget' && method === 'PUT') {
      if (st.failBudgetSave) return json({ error: 'Stub: boom' }, 500);
      st.budget = { ...st.budget, budgetGib: body.budgetGib, source: 'admin' }; return { ok: true };
    }
    if (rel === '/api/models/idle-unload' && method === 'GET') return st.idle;
    if (rel === '/api/models/idle-unload' && method === 'PUT') { st.idle = { ...st.idle, seconds: body.seconds ?? st.idle.defaultSeconds, source: body.seconds === null ? 'default' : 'setting', applied: false }; return { applied: false, apply: { state: 'pending' } }; }
    if (rel === '/api/models/presets/reload' && method === 'POST') {
      if (!body.unload && st.loadedAtReload.length) return json({ loaded: st.loadedAtReload }, 409);
      st.idle = { ...st.idle, applied: true }; return { unloaded: body.unload ? st.loadedAtReload : [] };
    }
    return undefined;
  };
  return { st, handler };
}

const adminRequests = (requests) => requests.filter((r) => /^\/api\/(admin|model-manager)\//.test(r.url) || /^\/api\/models\/(load|unload|delete|prune-missing|inference-budget|idle-unload|presets)/.test(r.url));
const dialogButton = (d, label) => [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === label);

async function engine(d, { open = true } = {}) {
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: true, inspectorOpen: open, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  await d.mount(d.React.createElement(ShellContext.Provider, { value: shell }, d.React.createElement(EngineSurface)));
  await d.settle(120);
}
// Each model is a row that opens to its controls (2026-12-01 redesign: no side card; the controls sit in the opened row). Helper models start collapsed (#248).
const pick = async (d, name) => {
  if (!d.q(`[data-model="${name}"]`)) {
    const h = d.q('button[aria-controls="v2-models-helpers-list"]');
    if (h && h.getAttribute('aria-expanded') === 'false') { await d.click(h); await d.settle(); }
  }
  const b = d.q(`[data-model="${name}"] > button`);
  if (b.getAttribute('aria-expanded') !== 'true') await d.click(b);
  await d.settle();
};

test('an administrator picks a model and sees Load or Unload and Delete; a member sees none and sends no model-admin request', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    assert.ok(d.q('button[aria-label="Load flash-9b"]'));
    assert.ok(d.q('button[aria-label="Delete flash-9b"]'));
    await pick(d, 'synth-27b');
    assert.ok(d.q('button[aria-label="Unload synth-27b"]'));
  });
  const w2 = world();
  await withDom(server, { role: 'member', hash: '#/engine', handler: w2.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    assert.equal(d.q('button[aria-label="Load flash-9b"]'), null);
    assert.equal(d.q('button[aria-label="Delete flash-9b"]'), null);
    assert.doesNotMatch(d.text(), /Memory budget|Clean up missing|Reload model settings/);
    assert.deepEqual(adminRequests(d.requests), []);
    assert.match(d.text(), /synth-27b/, 'the read-only list is still there');
  });
});

test('Load starts the model with classic\'s body and the list shows it loaded afterwards', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    await d.click(d.q('button[aria-label="Load flash-9b"]'));
    await d.settle(120);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/load').body, { name: 'flash-9b' });
    assert.equal(w.st.models.find((m) => m.name === 'flash-9b').loaded, true);
    assert.match(d.text(), /flash-9b is loading/);
    assert.ok(d.q('button[aria-label="Unload flash-9b"]'), 'the card now offers Unload');
  });
});

test('Unload a model that is answering a request says so; "Unload anyway" states what it stops and sends force', async () => {
  const w = world({ unloadBusy: true });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Unload synth-27b"]'));
    await d.settle();
    assert.match(d.text(), /answering a request right now/);
    assert.match(d.text(), /stops that reply part-way/);
    assert.equal(w.st.models[0].loaded, true);
    await d.click(d.byText('button', 'Unload anyway'));
    await d.settle(120);
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/models/unload')[1].body, { name: 'synth-27b', force: true });
    assert.equal(w.st.models[0].loaded, false);
  });
});

test('a refused forced unload says so and why, apart from the plain "try again when idle" refusal (#191)', async () => {
  for (const [code, want, wantNot] of [
    ['model_in_use', /could not be unloaded, even when forced/, /Try again when it is idle/],
    ['admin_required', /does not allow unloading a model that is answering a request[\s\S]*Ask an administrator/, /even when forced/],
  ]) {
    const w = world({ unloadBusy: true, forceRefusal: code });
    await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
      await engine(d);
      await pick(d, 'synth-27b');
      await d.click(d.q('button[aria-label="Unload synth-27b"]'));
      await d.settle();
      assert.match(d.text(), /answering a request right now/, 'the plain refusal is unchanged');
      assert.ok(d.byText('button', 'Unload anyway'));
      await d.click(d.byText('button', 'Unload anyway'));
      await d.settle(120);
      assert.match(d.text(), want, code);
      assert.doesNotMatch(d.text(), wantNot, code);
      assert.doesNotMatch(d.text(), /not set up on this server\.|"code"|admin_required|model_in_use/, 'server words are never shown');
      assert.equal(w.st.models[0].loaded, true, 'nothing unloaded');
    });
  }
});

test('a failed Load says it in plain words, never the server\'s words or a route', async () => {
  const w = world({ failLoad: true });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    await d.click(d.q('button[aria-label="Load flash-9b"]'));
    await d.settle();
    assert.match(d.text(), /busy with another request/);
    assert.doesNotMatch(d.text(), /\/srv|Error:|engine_busy/);
    assert.ok(d.q('button[aria-label="Load flash-9b"]'), 'the button is back');
  });
});

test('Delete: the confirm names the model, the space freed and "cannot be undone"; nothing is sent before it; Keep it sends nothing', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Delete synth-27b"]'));
    await d.settle();
    // The confirm names the model and its size, and says the file goes for good (#2026-12-01: Delete states what it really does).
    assert.match(d.text(), /Delete synth-27b \(17\.1 GB\)\?/);
    assert.match(d.text(), /Removes synth-27b from the list and permanently deletes its downloaded files/);
    assert.match(d.text(), /frees about 17\.1 GB/);
    assert.match(d.text(), /cannot be undone/);
    assert.equal(d.requests.some((r) => r.url === '/api/models/delete'), false);
    await d.click(dialogButton(d, 'Keep it'));
    await d.settle();
    assert.equal(d.requests.some((r) => r.url === '/api/models/delete'), false);
    assert.ok(w.st.models.some((m) => m.name === 'synth-27b'));
  });
});

test('Delete by name: confirmed delete sends classic\'s body, the model leaves the list and auto-routing roles are reported', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Delete synth-27b"]'));
    await d.settle();
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(150);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/delete').body, { name: 'synth-27b' });
    assert.equal(w.st.models.some((m) => m.name === 'synth-27b'), false);
    assert.equal(d.q('[data-model="synth-27b"]'), null);
    assert.match(d.text(), /synth-27b was deleted/);
    assert.match(d.text(), /Smart was cleared from auto-routing, which will pick another model/);
  });
});

test('Delete of a folder-configured model follows classic: the files go first, then its saved settings if chosen', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    await d.click(d.q('button[aria-label="Delete flash-9b"]'));
    await d.settle(120);
    assert.match(d.text(), /the file flash-9b\.gguf/);
    assert.match(d.text(), /Also remove its saved settings \(flash-9b, flash-9b-long\)/);
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(150);
    const urls = d.requests.map((r) => `${r.method} ${r.url}`);
    const del = urls.indexOf('POST /api/model-manager/models/delete');
    assert.ok(del >= 0, urls.join('\n'));
    assert.deepEqual(d.requests[del].body, { models: ['models/flash-9b.gguf'] });
    const sections = urls.filter((u) => u.startsWith('DELETE /api/model-manager/sections/'));
    assert.equal(sections.length, 2);
    assert.ok(urls.indexOf(sections[0]) > del, 'settings cleaned up after the files');
    assert.equal(urls.includes('POST /api/models/delete'), false, 'not also deleted by name');
  });
});

test('Delete: a model a service uses cannot be deleted, and the dialog says why instead of offering the button', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'embed-small');
    assert.equal(d.q('button[aria-label="Load embed-small"]'), null, 'no Load for a service model');
    await d.click(d.q('button[aria-label="Delete embed-small"]'));
    await d.settle();
    assert.match(d.text(), /embed-small is in use/);
    assert.match(d.text(), /Choose a different model for that service first/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
    assert.equal(d.requests.some((r) => r.url === '/api/models/delete'), false);
  });
});

test('Delete: when the server says a service still uses it, the dialog switches to that explanation and nothing is deleted', async () => {
  const w = world({ deleteRefusal: 'modelInUse' });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Delete synth-27b"]'));
    await d.settle();
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(120);
    assert.match(d.text(), /synth-27b is in use/);
    assert.ok(w.st.models.some((m) => m.name === 'synth-27b'));
  });
});

test('a failed Delete keeps the dialog open with plain words and the model stays', async () => {
  const w = world({ failDelete: 'Error: ENOENT at /srv/models/a.js:9' });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Delete synth-27b"]'));
    await d.settle();
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(120);
    assert.match(d.text(), /synth-27b could not be deleted\. Nothing was removed\. Try again\./);
    assert.doesNotMatch(d.text(), /ENOENT|\/srv|a\.js/);
    assert.ok(dialogButton(d, 'Delete for good'), 'still offered to try again');
    assert.ok(w.st.models.some((m) => m.name === 'synth-27b'));
  });
});

// Changed on purpose (2026-12-01): a model whose file the app cannot find is "not found by the app", never "gone from the disk" (the file
// may sit in a folder the app does not scan). The clean-up lives inside the folded group, lists exactly what it removes and says no file is touched.
const openNotFound = async (d) => { await d.click(d.q('button[aria-controls="v2-models-notFound-list"]')); await d.settle(); };

test('Not found by the app: a folded group with a count and a plain explanation; never "gone from the disk"', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    const head = d.q('button[aria-controls="v2-models-notFound-list"]');
    assert.match(head.textContent, /Not found by the app\s*1/);
    assert.equal(head.getAttribute('aria-expanded'), 'false');
    assert.equal(d.q('[data-model="gone-3b"]'), null, 'folded by default');
    assert.match(d.text(), /The files may still be on disk/);
    assert.doesNotMatch(d.text(), /gone from the disk|file missing/);
    await openNotFound(d);
    assert.ok(d.q('[data-model="gone-3b"]'));
  });
});

test('Clean up: lists exactly the entries it removes, says no file is touched, confirms, then removes only those entries', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await openNotFound(d);
    await d.click(d.byText('button', 'Remove 1 entry from the list'));
    assert.match(d.text(), /Remove 1 entry from the list\?/);
    assert.deepEqual(d.qa('[role="alertdialog"] ul[aria-label="Entries that will be removed"] li').map((li) => li.textContent), ['gone-3b']);
    assert.match(d.q('[role="alertdialog"]').textContent, /No file on disk is touched/);
    assert.equal(d.requests.some((r) => r.url === '/api/models/prune-missing'), false);
    await d.click(dialogButton(d, 'Remove entries only'));
    await d.settle(150);
    assert.equal(d.requests.filter((r) => r.url === '/api/models/prune-missing').length, 1);
    assert.match(d.text(), /Removed 1 entry from the list\. No file was touched\./);
    assert.equal(d.q('button[aria-controls="v2-models-notFound-list"]'), null);
  });
});

test('Clean up: an untrusted model folder and "nothing removed" are worded plainly', async () => {
  for (const [mode, says] of [['untrusted', /model folder looks unavailable/], ['none', /Nothing was removed/]]) {
    const w = world({ pruneMode: mode });
    await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
      await engine(d);
      await openNotFound(d);
      await d.click(d.byText('button', 'Remove 1 entry from the list'));
      await d.click(dialogButton(d, 'Remove entries only'));
      await d.settle(150);
      assert.match(d.text(), says);
      assert.ok(w.st.models.some((m) => m.missingFile), 'the entry is still listed');
    });
  }
});

test('Delete of a not-found model says it only removes the entry and that the file is not deleted', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await openNotFound(d);
    await pick(d, 'gone-3b');
    await d.click(d.q('button[aria-label="Delete gone-3b"]'));
    await d.settle(120);
    const dialog = d.q('[role="alertdialog"]').textContent;
    assert.match(dialog, /Remove gone-3b from the list\?/);
    assert.match(dialog, /removes only the list entry and its saved settings\. The file is not deleted/);
    await d.click(dialogButton(d, 'Remove from list'));
    await d.settle(150);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/delete').body, { name: 'gone-3b' });
    assert.match(d.text(), /gone-3b was removed from the list\. No file was deleted\./);
  });
});

test('Delete of a folder model whose file the scan cannot name: says it cannot delete it and offers no Delete button', async () => {
  const w = world();
  const handler = (rel, method, body) => (rel === '/api/model-manager/models' && method === 'GET' ? { models: [], unregistered: [] } : w.handler(rel, method, body));
  await withDom(server, { role: 'admin', hash: '#/engine', handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    await d.click(d.q('button[aria-label="Delete flash-9b"]'));
    await d.settle(120);
    assert.match(d.q('[role="alertdialog"]').textContent, /cannot find the file for flash-9b in its models folder, so it cannot delete it from here\. Nothing will be removed/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
    assert.ok(dialogButton(d, 'Close'));
  });
});

// The system model's confirm uses the same file check as every other delete: it promises a deletion from disk only when one will happen.
test('Delete of the system model: a downloaded one says its files are deleted and goes by name with the system confirmation', async () => {
  const w = world({ models: [...MODELS(), { name: 'decision-router', sizeGB: 1.2, loaded: false, labels: [], maxContext: 8192, suggested: false, source: 'cache', system: true }] });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'decision-router');
    await d.click(d.q('button[aria-label="Delete decision-router"]'));
    await d.settle(120);
    const dialog = d.q('[role="alertdialog"]').textContent;
    assert.match(dialog, /check messages before they are sent \(auto routing\)/);
    assert.match(dialog, /Removes decision-router from the list and permanently deletes its downloaded files from this server’s disk/);
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(150);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/delete').body, { name: 'decision-router', confirmSystem: true });
  });
});

test('Delete of the system model kept in the models folder: it goes by name only, so the confirm says the file would not be removed and offers no Delete', async () => {
  const w = world({ models: MODELS().map((m) => (m.name === 'flash-9b' ? { ...m, system: true } : m)) });
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'flash-9b');
    await d.click(d.q('button[aria-label="Delete flash-9b"]'));
    await d.settle(120);
    const dialog = d.q('[role="alertdialog"]').textContent;
    assert.match(dialog, /auto routing/);
    assert.match(dialog, /flash-9b is kept in the models folder, and the system model can only be deleted by name[\s\S]*Nothing will be removed/);
    assert.doesNotMatch(dialog, /permanently deletes|Also remove its saved settings/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
    assert.equal(d.requests.some((r) => r.url === '/api/models/delete' || r.url === '/api/model-manager/models/delete'), false);
  });
});

// Focus after a dialog whose opener may be gone: the result notice, never the document body.
test('after a delete or a clean-up the focus lands on the result notice', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    await d.click(d.q('button[aria-label="Delete synth-27b"]'));
    await d.settle();
    await d.click(dialogButton(d, 'Delete for good'));
    await d.settle(150);
    assert.equal(d.w.document.activeElement?.id, 'v2-engine-notice');
    assert.match(d.w.document.activeElement.textContent, /synth-27b was deleted/);
    await openNotFound(d);
    await d.click(d.byText('button', 'Remove 1 entry from the list'));
    await d.click(dialogButton(d, 'Remove entries only'));
    await d.settle(150);
    assert.equal(d.w.document.activeElement?.id, 'v2-engine-notice');
    assert.match(d.w.document.activeElement.textContent, /Removed 1 entry from the list/);
  });
  // Keep it (nothing changed) gives focus back to the button that opened the dialog, as before.
  const w2 = world();
  await withDom(server, { role: 'admin', hash: '#/engine', handler: w2.handler }, async (d) => {
    await engine(d);
    await pick(d, 'synth-27b');
    const opener = d.q('button[aria-label="Delete synth-27b"]');
    opener.focus();
    await d.click(opener);
    await d.settle();
    await d.click(dialogButton(d, 'Keep it'));
    await d.settle(60);
    assert.equal(d.w.document.activeElement, opener);
  });
});

test('Memory budget: shows the current value and range, refuses bad numbers before sending, saves classic\'s body', async () => {
  const w = world();
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w.handler }, async (d) => {
    await engine(d);
    const t = d.text();
    assert.match(t, /Now: 24 GiB/);
    assert.match(t, /Allowed: 4 GiB to 96 GiB/);
    const input = d.q('input[type="number"]');
    await d.setValue(input, '200');
    assert.match(d.text(), /Use a number from 4 GiB to 96 GiB/);
    assert.equal(d.byText('button', 'Save budget').disabled, true);
    await d.setValue(input, '32');
    assert.equal(d.byText('button', 'Save budget').disabled, false);
    await d.click(d.byText('button', 'Save budget'));
    await d.settle(120);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/inference-budget' && r.method === 'PUT').body, { budgetGib: 32 });
    assert.match(d.text(), /Saved\. The budget is now 32 GiB/);
    assert.match(d.text(), /Now: 32 GiB/);
  });
});

test('a failed budget save keeps the typed value and says so plainly; a failed read keeps the page with Try again; a server without it hides the section', async () => {
  const w = world({ failBudgetSave: true });
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w.handler }, async (d) => {
    await engine(d);
    await d.setValue(d.q('input[type="number"]'), '32');
    await d.click(d.byText('button', 'Save budget'));
    await d.settle(120);
    assert.match(d.text(), /That did not save\. The budget is unchanged\./);
    assert.doesNotMatch(d.text(), /boom|Stub/);
    assert.equal(d.q('input[type="number"]').value, '32', 'the typed value is kept');
    assert.match(d.text(), /Now: 24 GiB/);
  });
  const w2 = world({ failBudgetRead: true });
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w2.handler }, async (d) => {
    await engine(d);
    assert.match(d.text(), /memory budget could not be loaded/);
    assert.doesNotMatch(d.text(), /\/api\/|HTTP 500/);
    assert.ok(d.byText('button', 'Reload model settings'), 'the rest of the area still works');
    w2.st.failBudgetRead = false;
    await d.click([...d.qa('[data-engine-disclosure="memory"] button')].find((b) => b.textContent.trim() === 'Try again'));
    await d.settle(120);
    assert.match(d.text(), /Now: 24 GiB/);
  });
  const w3 = world({ hideBudget: true });
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w3.handler }, async (d) => {
    await engine(d);
    assert.doesNotMatch(d.text(), /Memory budget/);
    assert.match(d.text(), /Unload idle models/);
  });
});

test('Idle unload: shows the current time, saves the chosen one, says when it is not live yet, and Apply now confirms before unloading', async () => {
  const w = world({ loadedAtReload: ['synth-27b'] });
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w.handler }, async (d) => {
    await engine(d);
    assert.match(d.text(), /After 30 minutes idle/);
    const select = d.q('select');
    await d.act(async () => {
      Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(select, '7200');
      select.dispatchEvent(new d.w.Event('change', { bubbles: true }));
    });
    await d.click(d.byText('button', 'Save idle time'));
    await d.settle(120);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/idle-unload' && r.method === 'PUT').body, { seconds: 7200 });
    assert.match(d.text(), /Saved, but the engine has not picked it up yet\. It takes effect after the engine next reloads/);
    await d.click(d.byText('button', 'Apply now'));
    assert.match(d.text(), /Unload the loaded models and apply\?/);
    assert.match(d.text(), /stop part-way/);
    assert.equal(d.requests.some((r) => r.url === '/api/models/presets/reload'), false, 'nothing sent before the confirm');
    await d.click(dialogButton(d, 'Unload and apply'));
    await d.settle(150);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/presets/reload').body, { unload: true });
    assert.match(d.text(), /synth-27b was unloaded/);
  });
});

test('Reload model settings: a loaded model is reported first; "Unload them and apply" needs a confirm', async () => {
  const w = world({ loadedAtReload: ['synth-27b'] });
  await withDom(server, { role: 'admin', hash: '#/engine/memory', handler: w.handler }, async (d) => {
    await engine(d);
    await d.click(d.byText('button', 'Reload model settings'));
    await d.settle(120);
    assert.deepEqual(d.requests.find((r) => r.url === '/api/models/presets/reload').body, { unload: false });
    assert.match(d.text(), /synth-27b is loaded right now and keeps the old settings until unloaded/);
    await d.click(d.byText('button', 'Unload them and apply'));
    assert.equal(d.requests.filter((r) => r.url === '/api/models/presets/reload').length, 1, 'not sent before the confirm');
    await d.click(dialogButton(d, 'Unload and apply'));
    await d.settle(120);
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/models/presets/reload')[1].body, { unload: true });
  });
});

test('the unknown-error wording never leaks: every failure sentence is fixed text', async () => {
  const { modelErrorText } = await server.ssrLoadModule('/src/v2/surfaces/EngineAdmin.tsx');
  for (const junk of ['Error: x at /srv/a.js:1', 'HTTP 500', 'boom', '/api/models/delete failed: 500', 'stub: nope']) {
    const out = modelErrorText(new Error(junk), 'It did not work. Try again.', 'm');
    assert.equal(out, 'It did not work. Try again.', junk);
  }
  assert.match(modelErrorText(Object.assign(new Error('x'), { code: 'gate_busy' }), 'f', 'm'), /busy with another request/);
});
