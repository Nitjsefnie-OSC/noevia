'use strict';
// F4 extras: warn before deleting a model that holds a chat or vision role (the server clears the roles), and wait for an
// embedding or reranking service to let go of a model it has just stopped using (the server answers 409 modelInUse until it has).
// jsdom through Vite SSR with a fetch stub (not a real browser).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const MODELS = () => [
  { name: 'synth-27b', sizeGB: 17.1, loaded: true, labels: ['chatSmart'], maxContext: 131072, suggested: false, source: 'cache' },
  { name: 'plain-7b', sizeGB: 4.1, loaded: false, labels: [], maxContext: 32768, suggested: false, source: 'cache' },
  { name: 'embed-small', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, sidecarProtected: true },
];

function world(over = {}) {
  const st = { models: MODELS(), roles: { fast: 'flash-9b', smart: 'synth-27b', vision: 'synth-27b' }, rolesStatus: 200, refuseFirst: 0, refuseAlways: false, deletes: 0,
    embedModel: 'embed-big', managed: true, assignmentsStatus: 200, ...over };
  st.handler = (rel, method, body) => {
    if (rel === '/api/models/installed') return st.models;
    if (rel === '/api/stats') return { up: true };
    if (rel === '/api/auto-roles') return st.rolesStatus === 200 ? { configured: true, roles: st.roles } : json({ error: 'Stub: HTTP 500 /api/auto-roles' }, st.rolesStatus);
    if (rel === '/api/models/assignments') return st.assignmentsStatus === 200 ? { admin: true, services: [{ id: 'embedding', model: st.embedModel, state: 'ready', canChange: true, managed: st.managed }, { id: 'reranker', model: null, state: 'off', canChange: true }] } : json({ error: 'x' }, st.assignmentsStatus);
    if (rel === '/api/models/delete' && method === 'POST') {
      st.deletes++;
      if (st.refuseWith && st.deletes === 1) return json({ error: 'refused', errorId: st.refuseWith }, 409);
      if (st.refuseAlways || st.deletes <= st.refuseFirst) return json({ error: 'refused', errorId: 'modelInUse' }, 409);
      st.models = st.models.filter((m) => m.name !== body.name);
      const cleared = Object.entries(st.roles).filter(([, v]) => v === body.name).map(([k]) => k);
      return { ok: true, rolesCleared: cleared };
    }
    if (rel === '/api/model-manager/models' && method === 'GET') return { models: [], unregistered: [] };
    return undefined;
  };
  return st;
}
const dialogButton = (d, label) => [...d.w.document.querySelectorAll('[role="alertdialog"] button')].find((b) => b.textContent.trim() === label);
async function engine(d) {
  const { invalidateModelReads } = await d.ssr('/src/shared/model-reads.ts');
  invalidateModelReads();
  const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
  const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
  const shell = { isMobile: false, isTablet: true, inspectorOpen: true, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: {}, setLayout() {} };
  await d.mount(d.React.createElement(ShellContext.Provider, { value: shell }, d.React.createElement(EngineSurface)));
  await d.waitFor(() => d.q('[data-model]'), { what: 'the model list' });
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
const open = async (d, name) => { await pick(d, name); await d.click(d.q(`button[aria-label="Delete ${name}"]`)); await d.waitFor(() => d.q('[role="alertdialog"]'), { what: 'the delete dialog' }); await d.settle(120); };
const deleteCalls = (d) => d.requests.filter((r) => r.url === '/api/models/delete').length;
const fast = async () => { (await server.ssrLoadModule('/src/v2/data/engine-admin.ts')).RELEASE_RETRY.waitMs = 5; };

test('a model that holds a chat or vision role: the confirm names the roles and says they are cleared and auto-routing picks another; the result keeps saying so', async () => {
  const st = world();
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'synth-27b');
    const note = d.q('[role="alertdialog"] [role="note"]');
    assert.ok(note, 'a warning shows before anything is deleted');
    assert.match(note.textContent, /uses synth-27b for Smart and Vision/);
    assert.match(note.textContent, /those roles are cleared and auto-routing will pick another model for them/);
    assert.equal(deleteCalls(d), 0);
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /synth-27b was deleted/.test(d.text()), { what: 'synth-27b was deleted' });
    assert.equal(deleteCalls(d), 1);
    assert.match(d.text(), /synth-27b was deleted/);
    assert.match(d.text(), /Smart and Vision were cleared from auto-routing, which will pick another model/);
  });
});

test('one role reads in the singular; a model with no role shows no warning; an unreadable roles list says so honestly and still allows the delete', async () => {
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: world({ roles: { fast: 'synth-27b' } }).handler }, async (d) => {
    await engine(d);
    await open(d, 'synth-27b');
    assert.match(d.q('[role="alertdialog"] [role="note"]').textContent, /for Fast\. If you delete it, that role is cleared and auto-routing will pick another model for it/);
  });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: world().handler }, async (d) => {
    await engine(d);
    await open(d, 'plain-7b');
    assert.equal(d.q('[role="alertdialog"] [role="note"]'), null);
    assert.doesNotMatch(d.q('[role="alertdialog"]').textContent, /could not check/);
  });
  const st = world({ rolesStatus: 500 });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'synth-27b');
    const text = d.q('[role="alertdialog"]').textContent;
    assert.match(text, /could not check whether synth-27b is chosen for Fast, Smart, Vision, Code or Creative/);
    assert.doesNotMatch(text, /HTTP 500|\/api\//);
    assert.ok(dialogButton(d, 'Delete for good') && !dialogButton(d, 'Delete for good').disabled);
  });
});

test('the service lets go slowly: Delete waits with a plain message and tries again until it goes through', async () => {
  await fast();
  const st = world({ refuseFirst: 3 });
  // The fourth (successful) delete is held until the test lets it go, so the "Waiting…" note stays on screen while the test
  // looks at it however slowly the machine runs the retry timers (#160). Nothing here depends on a fixed pause.
  let release; const held = new Promise((r) => { release = r; });
  const handler = (rel, method, body) => (rel === '/api/models/delete' && st.deletes === 3 ? held.then(() => st.handler(rel, method, body)) : st.handler(rel, method, body));
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler }, async (d) => {
    await engine(d);
    await open(d, 'plain-7b');
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => deleteCalls(d) === 4, { what: 'the fourth delete request' });
    assert.match(d.text(), /Waiting for the service to let go of this model…/);
    release();
    await d.waitFor(() => /plain-7b was deleted/.test(d.text()), { what: 'plain-7b was deleted' });
    assert.equal(deleteCalls(d), 4, 'three refusals, then the delete');
    assert.equal(st.models.some((m) => m.name === 'plain-7b'), false);
    assert.match(d.text(), /plain-7b was deleted/);
    assert.doesNotMatch(d.text(), /Waiting for the service/);
  });
});

test('a service that really uses the model is not waited for: one try, then the plain explanation', async () => {
  await fast();
  const st = world({ refuseAlways: true, embedModel: 'plain-7b' });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'plain-7b');
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /plain-7b is in use/.test(d.text()), { what: 'the in-use explanation' });
    await d.settle(150); // nothing more may be sent: a negative check, so it keeps a short quiet period after the outcome
    assert.equal(deleteCalls(d), 1);
    assert.match(d.text(), /plain-7b is in use/);
    assert.match(d.text(), /Choose a different model for that service first/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
  });
});

test('a model opened as "in use" whose service has already let go can still be deleted, waiting as needed; when the assignments cannot be read it stays explained only', async () => {
  await fast();
  const st = world({ refuseFirst: 2 });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'embed-small');
    assert.match(d.text(), /has just stopped using this model/);
    assert.match(d.text(), /permanently deletes its downloaded files from this server’s disk/, 'a downloaded model: the engine deletes its files');
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /embed-small was deleted/.test(d.text()), { what: 'embed-small was deleted' });
    assert.equal(deleteCalls(d), 3);
    assert.match(d.text(), /embed-small was deleted/);
  });
  const blind = world({ assignmentsStatus: 500 });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: blind.handler }, async (d) => {
    await engine(d);
    await open(d, 'embed-small');
    assert.match(d.text(), /Choose a different model for that service first/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
    assert.equal(deleteCalls(d), 0);
  });
});

test('a folder model a service is letting go of: the confirm runs the same file check, so it never promises a deletion it cannot do', async () => {
  await fast();
  const folder = { name: 'embed-folder', sizeGB: 0.6, loaded: true, labels: ['embedding'], maxContext: 8192, suggested: false, sidecarProtected: true, source: 'preset', canDelete: false };
  const st = world({ models: [...MODELS(), folder] });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'embed-folder');
    assert.match(d.text(), /has just stopped using this model/);
    assert.match(d.text(), /cannot find the file for embed-folder in its models folder, so it cannot delete it from here/);
    assert.doesNotMatch(d.q('[role="alertdialog"]').textContent, /permanently deletes/);
    assert.equal(dialogButton(d, 'Delete for good'), undefined);
    assert.equal(deleteCalls(d), 0);
  });
});

// The system model is deleted by name with its confirmation; a refusal keeps its own meaning (#164 re-check).
const SYSTEM_MODEL = { name: 'decision-router', sizeGB: 1.2, loaded: false, labels: [], maxContext: 8192, suggested: false, source: 'cache', system: true };

test('system model: Delete goes by name with confirmSystem, and a modelInUse refusal is waited out and retried the same way', async () => {
  await fast();
  const st = world({ models: [...MODELS(), SYSTEM_MODEL], refuseFirst: 2 });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'decision-router');
    assert.match(d.q('[role="alertdialog"]').textContent, /auto routing[\s\S]*permanently deletes its downloaded files/);
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /decision-router was deleted/.test(d.text()), { what: 'decision-router was deleted' });
    const bodies = d.requests.filter((r) => r.url === '/api/models/delete').map((r) => r.body);
    assert.deepEqual(bodies, [1, 2, 3].map(() => ({ name: 'decision-router', confirmSystem: true })), 'two refusals, then the delete, all by name');
    assert.equal(d.requests.some((r) => r.url === '/api/model-manager/models/delete'), false);
    assert.match(d.text(), /decision-router was deleted/);
  });
});

test('a systemModel refusal switches to the plain system explanation instead of a generic failure', async () => {
  const st = world({ refuseWith: 'systemModel' });
  await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
    await engine(d);
    await open(d, 'plain-7b');
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /Noevia uses this model itself/.test(d.q('[role="alertdialog"]')?.textContent || ''), { what: 'the system-model explanation' });
    const dialog = d.q('[role="alertdialog"]').textContent;
    assert.match(dialog, /Noevia uses this model itself to check messages before they are sent \(auto routing\)/);
    assert.doesNotMatch(dialog, /could not be deleted/);
    assert.ok(st.models.some((m) => m.name === 'plain-7b'), 'nothing deleted yet');
    await d.click(dialogButton(d, 'Delete for good'));
    await d.waitFor(() => /plain-7b was deleted/.test(d.text()), { what: 'plain-7b was deleted' });
    assert.deepEqual(d.requests.filter((r) => r.url === '/api/models/delete').at(-1).body, { name: 'plain-7b', confirmSystem: true });
    assert.match(d.text(), /plain-7b was deleted/);
  });
});

test('the wait ends after classic\'s number of tries, and "Stop waiting" ends it at once', async () => {
  const mod = await server.ssrLoadModule('/src/v2/data/engine-admin.ts');
  assert.equal(mod.RELEASE_RETRY.attempts, 12, 'about 30 seconds like classic: 12 tries, 2.5 s apart');
  const old = { ...mod.RELEASE_RETRY };
  mod.RELEASE_RETRY.attempts = 3; mod.RELEASE_RETRY.waitMs = 5;
  try {
    const st = world({ refuseAlways: true });
    await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st.handler }, async (d) => {
      await engine(d);
      await open(d, 'plain-7b');
      await d.click(dialogButton(d, 'Delete for good'));
      await d.waitFor(() => deleteCalls(d) >= 3 && /plain-7b is in use|has just stopped using/.test(d.text()), { what: 'the third refusal and the plain explanation' });
      assert.equal(deleteCalls(d), 3);
      assert.match(d.text(), /plain-7b is in use|has just stopped using/);
    });
    mod.RELEASE_RETRY.attempts = 12; mod.RELEASE_RETRY.waitMs = 60;
    const st2 = world({ refuseAlways: true });
    await withDom(server, { role: 'admin', hash: '#/engine/all', handler: st2.handler }, async (d) => {
      await engine(d);
      await open(d, 'plain-7b');
      await d.click(dialogButton(d, 'Delete for good'));
      await d.waitFor(() => dialogButton(d, 'Stop waiting'), { what: 'the Stop waiting button' });
      await d.click(dialogButton(d, 'Stop waiting'));
      await d.waitFor(() => d.q('[role="alertdialog"]') === null, { what: 'the dialog to close' });
      const seen = deleteCalls(d);
      await d.settle(300);
      assert.equal(deleteCalls(d), seen, 'no more tries after Stop waiting');
      assert.equal(d.q('[role="alertdialog"]'), null, 'the dialog closed');
    });
  } finally { Object.assign(mod.RELEASE_RETRY, old); }
});
