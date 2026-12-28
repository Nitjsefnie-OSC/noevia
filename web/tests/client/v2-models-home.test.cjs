'use strict';
// The Models page (surfaces/ModelsHome.tsx, data/model-kinds.ts): every kind of model with what really does it here, and four things to do. Answers shaped like
// the real server's; made-up names. Above all: nothing is called ready, missing or absent that the server didn't say.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const GIB = 1024 ** 3;
const m = (name, x = {}) => ({ name, sizeGB: 5, loaded: false, labels: [], maxContext: null, suggested: false, status: 'unloaded', kind: 'chat', chatCapable: true, servable: true, missingFile: false, servedElsewhere: false, ...x });
const BRAIN = 'Synth4-35B-A3B-Unbound-v1.4-Q4_K_M';
const INSTALLED = [m(BRAIN, { loaded: true, status: 'loaded', kind: 'vision', labels: ['vision'] }), m('Synth4-35B-A3B-DFlash2-tap1-Q8_0', { kind: 'drafter', targetModel: BRAIN, chatCapable: false }),
  m('pebble-4-26B-A4B-it-abliterated-Q4_K'), m('pebble-4-E4B-it-Q4_K'), m('Half-7B-Q4_K_M', { missingFile: true }), m('steer-vector', { kind: 'control', chatCapable: false }), m('findembed-2-Q8_0', { kind: 'embedding', chatCapable: false })];
const SERVICES = [{ id: 'embedding', model: 'findembed-2-Q8_0', state: 'unloaded', canChange: true }, { id: 'reranker', model: 'sorter-base', state: 'active', canChange: true }, { id: 'decision', model: 'tiny-0.8b', state: 'active', canChange: false },
  { id: 'sensitivity', model: 'careful', state: 'active', canChange: false }, { id: 'ocr', model: null, state: 'active', canChange: false }, { id: 'documents', model: null, state: 'active', canChange: false }];
const HELPERS = { helpers: [{ name: 'Listener', roles: ['voiceIn'], state: 'waiting', where: 'processor', usedBy: ['chat'] }, { name: 'Speaker', roles: ['voiceOut'], state: 'waiting', where: 'processor', usedBy: ['novie'] }, { name: 'Painter', roles: ['draws'], state: 'waiting', usedBy: ['novie'] }, { name: 'Way finder', roles: ['router'], state: 'ready', where: 'AI chip', usedBy: ['chat'] }] };
const card = (id, used) => ({ id, kind: 'gpu', name: `Synth ${id}`, inference: true, memTotalBytes: 16 * GIB, memUsedBytes: used });
const DEVICES = { measuredAt: '2026-12-27T15:00:00Z', machines: [{ machineId: 'engine', name: 'BOX', kind: 'engine', source: 'agent', reason: null, devices: [card('a', 14 * GIB), card('b', 13 * GIB), { id: 'ram', kind: 'ram', name: 'RAM', memTotalBytes: 61 * GIB, memUsedBytes: 30 * GIB }] }], activity: [] };

const net = ({ installed = INSTALLED, services = SERVICES, helpers = null, devices = DEVICES, drive = { free: 393 * GIB, total: 916 * GIB }, live = false } = {}) => (rel) => {
  if (live && rel.split('?')[0] === '/api/features') return { flags: { engineView: true } };
  if (rel === '/api/models/assignments') return typeof services === 'number' ? json({ error: 'x' }, services) : { admin: true, available: true, services };
  if (rel === '/api/models/installed') return typeof installed === 'number' ? json({ error: 'x' }, installed) : installed;
  if (rel === '/api/models/helpers') return helpers ?? json({ error: 'not found' }, 404);
  if (rel === '/api/engine/devices') return devices ?? json({ error: 'x' }, 502);
  if (rel === '/api/model-manager/overview') return drive ? { modelsDir: { disk: drive } } : json({ error: 'x' }, 502);
  return undefined;
};
async function page(options, fn, role = 'admin', section = '') {
  await withDom(server, { role, hash: '#/settings/engine', handler: net(options) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface, { embedded: { section, lead: null } }));
    const row = (g) => d.q(`[data-home-group="${g}"]`), role_ = (r) => d.q(`[data-home-role="${r}"]`);
    await fn({ ...d, row, role: role_, home: () => d.waitFor(() => d.q('[data-models-home]')), say: (el) => el.textContent.replace(/\s+/g, ' ').trim() });
  });
}

test('names are short, and two models are never called the same', async () => {
  await withDom(server, {}, async (d) => {
    const { shortName, helperName } = await d.ssr('/src/v2/data/model-kinds.ts'); const all = INSTALLED.filter((x) => x.chatCapable).map((x) => x.name);
    assert.deepEqual([helperName('Synth4-35B-A3B-DFlash2-tap1-Q8_0', BRAIN), helperName(BRAIN, BRAIN)], ['DFlash2 tap1', 'Synth4']);
    assert.deepEqual([BRAIN, 'pebble-4-26B-A4B-it-abliterated-Q4_K', 'pebble-4-E4B-it-Q4_K', 'Synth3.8-Flash-Next-GSQ-RCO-abliterated-IQ3_XXS', 'Chonk-Nano-95B-A7B-Preview-MXFP4_MOE', 'Ink-2-Mini-Unbound-v3.1-Q4_K_M', 'sorter-multilingual-base'].map((n) => shortName(n, all)),
      ['Synth4', 'pebble 4 26B', 'pebble 4 E4B', 'Synth3.8 Flash Next', 'Chonk Nano', 'Ink 2 Mini', 'sorter multilingual']);
    assert.equal(shortName('findembed-text-v1.Q8_0'), 'findembed text');
    const real = [BRAIN, 'Synth4-35B-A3B-Unbound-Q4_K_M', 'Chonk-Nano-95B-A7B-Preview-MXFP4_MOE', 'Chonk-Nano-95B-A7B-Preview-UD-IQ3_XXS', 'Lama-3.1-8B-Instruct', 'Lama-3.2-3B-Instruct', 'Muse-Glimmer-1.5-30B-INT4', 'Muse-Glimmer-1.5-8B', 'Mist-7B', 'Mist-7B-it'];
    const called = real.map((n) => shortName(n, real)); assert.equal(new Set(called).size, real.length, called.join(' | '));
    assert.deepEqual(called.slice(0, 8), ['Synth4 35B (v1.4)', 'Synth4-35B-A3B-Unbound-Q4_K_M', 'Chonk Nano 95B (MXFP4_MOE)', 'Chonk Nano 95B (UD IQ3_XXS)', 'Lama 3.1', 'Lama 3.2', 'Muse Glimmer 1.5 30B', 'Muse Glimmer 1.5 8B']);
  });
});

test('the page: one sentence, the kinds, and behind each what the server says', async () => {
  await page({ helpers: HELPERS }, async (t) => {
    await t.home();
    assert.match(t.say(t.q('.mh-hero')), /^Everything is fine\. Synth4 is loaded and answers here\.5\.0 GB free on the graphics cards\. 393 GB free on the drive\.$/);
    assert.deepEqual(['talks', 'finds', 'sees', 'hears', 'acts', 'checks'].map((g) => t.say(t.row(g).querySelector('.mh-main')) + ' | ' + t.say(t.row(g).querySelector('.mh-state'))),
      ['Synth4 | Ready', 'findembed 2, sorter | Starts when needed', 'Synth4, Painter | Ready', 'Listener, Speaker | Starts when needed', 'Way finder, tiny | Ready', 'careful | Ready']);
    for (const g of ['talks', 'sees', 'hears', 'acts', 'checks']) await t.click(t.row(g));
    assert.match(t.say(t.role('draft')), /DFlash2 tap1This server can.t say yet$/, 'the list names it, not whether the engine uses it'); assert.match(t.say(t.role('others')), /pebble 4 26B, pebble 4 E4B.*Not loaded/);
    assert.doesNotMatch(t.text(), /Half|steer.vector/, 'half a model and a steering file are no models to choose');
    for (const r of ['notices', 'makesMusic', 'video', 'screen']) assert.match(t.say(t.role(r)), /Find one$/, `${r}: the server knows of none`);
    assert.match(t.say(t.role('private')), /never sends your Diary.*Fixed rules, no model.*Always on/);
    await t.click(t.role('makesMusic').querySelector('button')); assert.equal(t.w.location.hash, '#/settings/engine#add');
  });
});

test('a server without the list of helpers: said so, never "nothing here" and never a card for Novie', async () => {
  await page({}, async (t) => {
    await t.home(); assert.match(t.say(t.row('hears')), /This server can.t say yet$/); await t.click(t.row('hears')); await t.click(t.row('sees'));
    assert.equal(t.qa('.mh-find').length, 0); assert.doesNotMatch(t.text(), /Nothing here yet/); assert.ok(!t.q('[data-home-act=novie]'));
  });
  await page({ helpers: { helpers: 'broken' } }, async (t) => { await t.home(); assert.match(t.say(t.row('hears')), /can.t say yet$/); });
});

test('what is wrong is said first; what isn\'t known isn\'t made up', async () => {
  await page({ services: SERVICES.map((s) => (s.id === 'ocr' ? { ...s, state: 'missing' } : s)), devices: null, drive: null }, async (t) => {
    await t.home(); await t.waitFor(() => /how much room/.test(t.say(t.q('.mh-hero'))), { timeout: 6000, what: 'the second refusal' }); assert.match(t.say(t.q('.mh-hero')), /^This needs a look: Reads scans\.This server doesn.t say how much room is left\.$/); assert.equal(t.q('.mh-hero').dataset.ok, undefined); assert.match(t.say(t.row('sees')), /Not there$/);
  });
  await page({ installed: INSTALLED.map((x) => ({ ...x, loaded: false, status: 'unloaded' })) }, async (t) => { await t.home(); assert.match(t.say(t.q('.mh-hero')), /^No model is loaded right now/); assert.match(t.say(t.row('talks')), /Not loaded$/); });
  await page({ devices: { ...DEVICES, machines: [{ ...DEVICES.machines[0], devices: [card('a', null), card('b', 13 * GIB)] }] } }, async (t) => {
    await t.home(); assert.doesNotMatch(t.say(t.q('.mh-hero')), /graphics/); await t.click(t.q('[data-home-act=room]')); const lines = t.qa('.mh-bar').map(t.say);
    assert.deepEqual(lines, ['Graphics card 1This server can’t say yet', 'Graphics card 213 of 16 GB used', 'Drive523 of 916 GB used', 'Speed of the last answerNothing measured yet']);
  });
});

test('what each model says of itself, and "Everything is fine" only when everything was answered for', async () => {
  const hero = (t) => t.say(t.q('.mh-hero p')), brain = (x) => INSTALLED.map((r) => (r.name === BRAIN ? { ...r, ...x } : r));
  await page({}, async (t) => { await t.home(); assert.equal(hero(t), 'Synth4 is loaded and answers here.', 'without the list of helpers nobody knows whether everything is'); });
  await page({ helpers: HELPERS, installed: brain({ status: 'sleeping' }) }, async (t) => { await t.home(); assert.equal(hero(t), 'Everything is fine. Synth4 is resting and wakes with the next message.'); assert.match(t.say(t.row('talks')), /Synth4Starts when needed$/); });
  await page({ helpers: HELPERS, installed: INSTALLED.map((r) => (/26B/.test(r.name) ? { ...r, loaded: true, status: 'sleeping' } : r)) }, async (t) => { await t.home(); assert.equal(hero(t), 'Everything is fine. Synth4 is loaded and answers here.', 'the one asleep is not called loaded'); });
  const off = SERVICES.map((s) => ({ ...s, model: null, state: 'off' }));
  await page({ helpers: { helpers: [] }, services: off, installed: [m('Plain-7B', { loaded: true, status: 'loaded' })] }, async (t) => { await t.home(); assert.deepEqual(['finds', 'sees', 'hears', 'acts', 'checks'].map((g) => t.say(t.row(g).querySelector('.mh-state'))), ['Off', 'Off', 'Nothing here yet', 'Off', 'Off'], 'all of it was answered for'); });
  await page({ helpers: HELPERS, installed: brain({ status: 'loading' }) }, async (t) => { await t.home(); assert.match(hero(t), /^No model is loaded/); assert.match(t.say(t.row('talks')), /Synth4Being loaded$/); });
  for (const x of [{ loaded: false, status: 'failed' }, { loaded: false, failed: true }, { loaded: false, loadProblem: 'engine_unsupported' }, { loaded: false, exitCode: 1 }]) await page({ helpers: HELPERS, installed: brain(x) }, async (t) => { await t.home(); assert.match(hero(t), /^This needs a look: Others you can load/); assert.match(t.say(t.row('talks')), /Could not be loaded$/); });
  await page({ helpers: HELPERS, installed: brain({ loaded: false, status: 'unloaded' }) }, async (t) => { await t.home(); await t.click(t.row('sees')); assert.match(t.say(t.role('pictures')), /Synth4Not loaded$/, 'it is here, only not loaded'); });
  await page({ helpers: { helpers: [...HELPERS.helpers, { name: 'Notebook', roles: ['memory'], state: 'missing', usedBy: ['novie'] }] } }, async (t) => { await t.home(); assert.match(hero(t), /^This needs a look: Notebook\.$/); });
  for (const state of ['odd', undefined]) await page({ helpers: { helpers: [{ ...HELPERS.helpers[0], state }] } }, async (t) => { await t.home(); assert.doesNotMatch(hero(t), /Everything is fine/); assert.match(t.say(t.row('hears')), /can.t say yet$/); });
  await page({ services: SERVICES.map((s) => (s.id === 'reranker' ? { ...s, state: 'off' } : s.id === 'embedding' ? { ...s, state: 'switching' } : s)) }, async (t) => { await t.home(); assert.match(t.say(t.row('finds')), /findembed 2Being switched$/); });
  await page({ devices: null }, async (t) => { await t.home(); await t.click(t.q('[data-home-act=room]')); assert.match(t.say(t.qa('.mh-bar').at(-1)), /can.t say yet$/); });
  await page({ installed: [m('Old-7B'), m('nomic-embed-text')].map(({ kind, chatCapable, servable, ...r }) => r) }, async (t) => { await t.home(); await t.click(t.row('talks')); assert.match(t.say(t.role('others')), /Old/); assert.doesNotMatch(t.say(t.role('others')), /nomic/); });
});

test('a check that shares another service is called by its model; one that is off has none', async () => {
  await page({ services: SERVICES.map((s) => (s.id === 'sensitivity' ? { ...s, model: null, shared: true } : s.id === 'reranker' ? { ...s, model: null, state: 'off' } : s)) }, async (t) => {
    await t.home(); await t.click(t.row('checks')); assert.match(t.say(t.role('sensitive')), /tinyReady$/); await t.click(t.row('finds')); assert.match(t.say(t.role('best')), /Off$/); await t.click(t.row('sees')); assert.match(t.say(t.role('scans')), /Built inReady$/);
  });
});

test('the four actions lead to where it is done; Novie\'s only with what is hers', async () => {
  await page({ helpers: HELPERS }, async (t) => {
    await t.home(); assert.deepEqual(t.qa('[data-home-act]').map((b) => b.dataset.homeAct), ['add', 'room', 'free', 'novie']);
    await t.click(t.q('[data-home-act=novie]')); assert.deepEqual(t.qa('[data-home-novie] li').map(t.say), ['SpeakerProcessorStarts when needed', 'PainterStarts when needed']);
    await t.click(t.q('[data-home-act=room]')); assert.ok(!t.q('[data-home-novie]')); assert.match(t.say(t.q('.mh-when')), /^Read at .*Read again$/);
    const n = t.requests.filter((r) => r.url === '/api/engine/devices').length; await t.click(t.q('[data-home-again]')); await t.waitFor(() => t.requests.filter((r) => r.url === '/api/engine/devices').length === n + 1);
    await t.click(t.q('[data-home-act=free]')); assert.equal(t.w.location.hash, '#/settings/engine#free');
  });
  await page({}, async (t) => { await t.home(); await t.click(t.q('[data-home-act=add]')); assert.equal(t.w.location.hash, '#/settings/engine#add'); });
  await page({}, async (t) => { await t.home(); await t.click(t.q('[data-home-all]')); assert.equal(t.w.location.hash, '#/settings/engine#all'); });
});

test('the way there and back: the full page has its own address on a wide screen too, the live view is one step from the home, and "Find one" says for what', async () => {
  await withDom(server, {}, async (d) => { const { resolveSettingsPage } = await d.ssr('/src/v2/lib/settings-search.ts'); assert.equal(resolveSettingsPage('engine', true, 'all').canonical, null); });
  await page({}, async (t) => { await t.click(await t.waitFor(() => t.q('[data-engine-home]'))); assert.equal(t.w.location.hash, '#/settings/engine'); }, 'admin', 'all');
  await page({ live: true }, async (t) => { await t.home(); await t.click(t.q('[data-home-act=room]')); await t.click(await t.waitFor(() => t.q('[data-home-room] [data-engine-open-live]'))); assert.equal(t.w.location.hash, '#/settings/engine#live'); });
  await page({}, async (t) => { await t.home(); await t.click(t.q('[data-home-act=room]')); assert.equal(t.q('[data-engine-open-live]'), null, 'no live view on this server, no way to it'); });
  await page({ helpers: HELPERS }, async (t) => { await t.home(); await t.click(t.row('hears')); const names = t.qa('.mh-find').map((b) => b.getAttribute('aria-label')); assert.deepEqual(names, ['Find one: Notices when you talk', 'Find one: Listens to music', 'Find one: Makes music']); });
});

test('a change of the models is followed here, and asks nothing where the home isn\'t shown', async () => {
  const asks = (t) => t.requests.filter((r) => r.url === '/api/models/helpers').length;
  for (const [role, section, more] of [['admin', '', 1], ['admin', 'all', 0], ['member', '', 0]]) await page({}, async (t) => {
    await t.waitFor(() => t.q(more ? '[data-models-home]' : '[data-engine-unified]')); const n = asks(t);
    const { notifyModelsChanged } = await t.ssr('/src/shared/models-changed.ts'); await t.act(async () => { notifyModelsChanged(); }); await t.settle(120); assert.equal(asks(t) - n, more, `${role} ${section}`);
  }, role, section);
});

test('reading again fails: the page says from when it is, instead of looking new', async () => {
  let down = false; const answer = net({ helpers: HELPERS });
  await withDom(server, { role: 'admin', hash: '#/settings/engine', handler: (rel) => (down && rel === '/api/models/assignments' ? json({ error: 'x' }, 502) : answer(rel)) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface, { embedded: { section: '', lead: null } })); await d.waitFor(() => d.q('.mh-hero[data-ok]')); await d.click(d.q('[data-home-act=room]'));
    down = true; const n = d.requests.length; await d.click(d.q('[data-home-again]')); await d.waitFor(() => /could not be read again\. What you see is from/.test(d.q('.mh-hero').textContent)); assert.equal(d.q('.mh-hero[data-ok]'), null);
    assert.equal(d.requests.slice(n).filter((r) => r.url !== '/api/models/assignments').length, 0, 'and nothing else is asked for');
    down = false; await d.click(d.q('[data-home-again]')); await d.waitFor(() => d.q('.mh-hero[data-ok]'));
  });
});

test('as the live server answers: speed helpers without saying whose, the engine\'s own count, and a question refused while busy', async () => {
  const listed = INSTALLED.map((r) => (r.kind === 'drafter' ? { ...r, targetModel: null, status: 'unloaded' } : r));
  const counted = (n) => ({ ...DEVICES, activity: [{ machineId: 'engine', model: BRAIN, state: 'idle', tokensPerSecond: null, slots: [{ id: 0, working: false, contextUsed: 0, contextSize: 262144, draftAccepted: n && 981, draftGenerated: n, draftReplies: 10 }] }] });
  const draft = async (x) => { let said; await page(x, async (t) => { await t.home(); await t.click(t.row('talks')); said = t.say(t.role('draft')); }); return said; };
  assert.match(await draft({ installed: listed, devices: counted(1640) }), /Speeds up the loaded model\s?Ready$/); // it works; which of them, nobody says
  const as = (x, rows = listed) => rows.map((r) => (r.name === BRAIN ? { ...r, ...x } : r));
  assert.match(await draft({ installed: as({ status: 'sleeping' }), devices: counted(1640) }), /Starts when needed$/, 'it rests with its model');
  assert.match(await draft({ installed: as({ status: 'loading' }), devices: counted(1640) }), /can.t say yet$/, 'a count from before says nothing about a model that is being loaded');
  assert.match(await draft({ installed: INSTALLED.map((r) => (r.kind === 'drafter' ? { ...r, failed: true } : r)), devices: counted(1640) }), /DFlash2 tap1\s?Could not be loaded$/, 'a fault is never painted over');
  assert.match(await draft({ installed: listed, devices: counted(0) }), /can.t say yet$/, 'there are some: never "Find one"');
  assert.match(await draft({ installed: listed.filter((r) => r.kind !== 'drafter'), devices: counted(0) }), /Find one$/);
  let asked = 0; const answer = net({ helpers: HELPERS });
  await withDom(server, { role: 'admin', hash: '#/settings/engine', handler: (rel) => (rel === '/api/model-manager/overview' && (asked += 1) === 1 ? json({ error: 'busy' }, 503) : answer(rel)) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    await d.mount(d.React.createElement(EngineSurface, { embedded: { section: '', lead: null } })); await d.waitFor(() => d.q('.mh-hero')); assert.doesNotMatch(d.q('.mh-hero').textContent, /on the drive|doesn.t say how much/, 'not said before it is known');
    await d.waitFor(() => /393 GB free on the drive/.test(d.q('.mh-hero').textContent), { timeout: 6000 }); await d.settle(3000); assert.equal(asked, 2, 'once more, not for ever');
  });
});

test('Add a model and Free up space are pages of their own: the one thing, and the way back; a member never gets them', async () => {
  await withDom(server, {}, async (d) => { const { resolveSettingsPage } = await d.ssr('/src/v2/lib/settings-search.ts'); for (const p of ['add', 'free']) assert.equal(resolveSettingsPage('engine', true, p).canonical, null); });
  await page({}, async (t) => {
    await t.waitFor(() => t.q('[data-engine-alone=add] [data-hub-search]')); assert.equal(t.q('[data-engine-unified]'), null); assert.equal(t.q('[data-models-home]'), null); assert.equal(t.q('li[data-model]'), null);
    assert.equal(t.q('[data-engine-downloads]'), null, 'nothing runs: nothing about downloads');
    await t.click(t.q('[data-engine-home]')); assert.equal(t.w.location.hash, '#/settings/engine');
  }, 'admin', 'add');
  let jobs = [{ id: 'old', repo: 'pub/old', filename: 'Old-Q4.gguf', status: 'done', pct: 100, bytes: 4e9, downloaded: 4e9, error: null }]; const answer = net({ helpers: HELPERS }), posts = [];
  await withDom(server, { role: 'admin', hash: '#/settings/engine#add', handler: (rel, method) => {
    if (/^\/api\/model-manager\/downloads/.test(rel)) return { jobs }; if (/\/safe-defaults$/.test(rel)) { posts.push(rel); return { ok: true }; }
    if (rel === '/api/model-manager/sections') return { revision: 'r', unregistered: jobs.some((j) => j.id === 'new' && j.status === 'done') && !posts.length ? ['New-Q4'] : [] };
    if (rel === '/api/models/presets/reload') return json({ error: 'A model is loaded.', reason: 'engine_moved' }, 409); return answer(rel);
  } }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx'); const { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(EngineSurface, { embedded: { section: 'add', lead: null } })); await d.waitFor(() => d.q('[data-hub-search]')); await d.settle(100); assert.equal(d.q('[data-engine-downloads]'), null, 'an old one is no news');
    const one = { ...jobs[0], id: 'new', repo: 'pub/new', filename: 'New-Q4.gguf' }; jobs = [{ ...one, status: 'downloading', pct: 40 }, ...jobs]; await d.act(async () => { notifyDownloadsChanged(); });
    const box = await d.waitFor(() => d.q('[data-engine-downloads]')); assert.ok(box.compareDocumentPosition(d.q('[data-hub-search]')) & 4, 'above the search'); assert.match(box.textContent, /New-Q4.*40%/); assert.doesNotMatch(box.textContent, /Old-Q4/);
    jobs = [one, jobs[1]]; await d.act(async () => { notifyDownloadsChanged(); }); await d.waitFor(() => /can be used once the loaded models have been unloaded/.test(d.q('[data-engine-downloads]')?.textContent ?? ''), { what: 'the truth about when it shows' }); assert.equal(posts.length, 1);
  });
  await page({}, async (t) => {
    await t.waitFor(() => t.q('[data-engine-alone=free] li[data-model]')); assert.equal(t.q('[data-hub-search]'), null); assert.equal(t.q('[data-engine-unified]'), null);
    const n = t.requests.filter((r) => r.url === '/api/models/installed').length; const { notifyModelsChanged } = await t.ssr('/src/shared/models-changed.ts'); await t.act(async () => { notifyModelsChanged(); }); await t.settle(100); assert.ok(t.requests.filter((r) => r.url === '/api/models/installed').length > n, 'it follows a removal');
  }, 'admin', 'free');
  for (const p of ['add', 'free']) await page({}, async (t) => { await t.waitFor(() => t.q('[data-engine-unified]')); assert.equal(t.q('[data-engine-alone]'), null); }, 'member', p);
});

test('a model whose file and settings are here but which the engine does not know yet: said so everywhere, never offered, and removable', async () => {
  const NEW = m('Fresh-0.6B-Q4_K_M', { status: 'pending-reload', pendingReload: true, servable: false, source: 'preset', canDelete: false, sizeGB: 0.4 }), installed = [...INSTALLED, NEW];
  await page({ helpers: HELPERS, installed }, async (t) => {
    await t.home(); assert.match(t.say(t.q('.mh-hero p')), /^Everything is fine\. Synth4 is loaded/, 'nothing is wrong with it'); await t.click(t.row('talks')); assert.match(t.say(t.role('others')), /Fresh/); assert.match(t.say(t.role('brain')), /^.*Synth4Ready$/);
  });
  await page({ helpers: HELPERS, installed: [INSTALLED[0], NEW] }, async (t) => { await t.home(); await t.click(t.row('talks')); assert.match(t.say(t.role('others')), /FreshHere, but the engine doesn.t know it yet$/); });
  await page({ installed }, async (t) => {
    assert.doesNotMatch(t.text(), /Every model on this server is loaded/);
    const li = await t.waitFor(() => t.q('li[data-model="Fresh-0.6B-Q4_K_M"]')), part = li.closest('section'); assert.match(t.say(part), /^Here, but the engine doesn.t know it yet1Its file and its settings are here\./); assert.equal(t.q('#v2-models-failed'), null, 'it did not fail');
    await t.click(li.querySelector('button')); const names = [...li.querySelectorAll('button')].map((b) => b.textContent); assert.ok(names.includes('Delete') && !names.includes('Load') && !names.includes('Set role'), names.join('|'));
  }, 'admin', 'free');
  await page({ installed: [INSTALLED[0], NEW] }, async (t) => { await t.waitFor(() => t.q('li[data-model]')); assert.doesNotMatch(t.text(), /Every model on this server is loaded/, 'one is not'); }, 'admin', 'free');
  await page({ installed: [INSTALLED[0]] }, async (t) => { await t.waitFor(() => t.q('li[data-model]')); assert.match(t.text(), /Every model on this server is loaded/); }, 'admin', 'free');
  await page({ devices: null, drive: null }, async (t) => { await t.home(); assert.doesNotMatch(t.say(t.q('.mh-hero')), /doesn.t say how much/); await t.waitFor(() => /doesn.t say how much room is left/.test(t.say(t.q('.mh-hero'))), { timeout: 6000, what: 'after the second refusal it is said' }); });
  await withDom(server, {}, async (d) => {
    const { isListableChatRow, isChatModelRow } = await d.ssr('/src/shared/model-kind.ts'), { offeredForRole } = await d.ssr('/src/v2/lib/auto-roles.ts'), { tunableModels } = await d.ssr('/src/v2/surfaces/Engine.tsx');
    assert.deepEqual([isListableChatRow(NEW), isChatModelRow(NEW), offeredForRole(NEW), tunableModels([NEW]).length], [false, false, false, 0]);
  });
  // The page asks the list after a download: being listed is not being ready.
  let jobs = [{ id: 'f', repo: 'pub/f', filename: 'Fresh-0.6B-Q4_K_M.gguf', status: 'downloading', pct: 50, bytes: 4e8, downloaded: 2e8, error: null }]; const answer = net({ installed });
  await withDom(server, { role: 'admin', hash: '#/settings/engine#add', handler: (rel) => (/^\/api\/model-manager\/downloads/.test(rel) ? { jobs } : rel === '/api/model-manager/sections' ? { revision: 'r', unregistered: [] } : answer(rel)) }, async (d) => {
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache(); const { EngineSurface } = await d.ssr('/src/v2/surfaces/Engine.tsx'), { notifyDownloadsChanged } = await d.ssr('/src/v2/data/model-catalog.ts');
    await d.mount(d.React.createElement(EngineSurface, { embedded: { section: 'add', lead: null } })); await d.waitFor(() => /50%/.test(d.q('[data-engine-downloads]')?.textContent ?? ''));
    jobs = [{ ...jobs[0], status: 'done', pct: 100 }]; await d.act(async () => { notifyDownloadsChanged(); }); await d.waitFor(() => /can be used once the loaded models/.test(d.q('[data-engine-downloads]').textContent)); assert.doesNotMatch(d.q('[data-engine-downloads]').textContent, /ready to use/);
    jobs = [...jobs, { ...jobs[0], id: 'quick', filename: 'Quick-Q4.gguf', status: 'error', error: 'HTTP 404' }]; await d.act(async () => { notifyDownloadsChanged(); }); await d.waitFor(() => /Quick-Q4/.test(d.q('[data-engine-downloads]').textContent), { what: 'one that failed before it was seen running' });
  });
});

test('everything else stays: an address with a part, a member, and a server that can\'t say it get the whole page', async () => {
  await page({}, async (t) => { await t.waitFor(() => t.q('[data-engine-unified]')); assert.ok(!t.q('[data-models-home]')); }, 'admin', 'all');
  await page({}, async (t) => { await t.waitFor(() => t.q('[data-engine-unified]')); assert.ok(!t.requests.some((r) => r.url === '/api/models/helpers')); }, 'member');
  for (const services of [404, 403, 500]) await page({ services }, async (t) => { await t.waitFor(() => t.q('[data-engine-unified]')); });
  await page({ installed: 502 }, async (t) => { await t.waitFor(() => t.q('[data-engine-unified]')); });
});

test('PR #4926 helper where: translates processor, cards and AI chip; unknown value shows nothing', async () => {
  await withDom(server, {}, async (d) => {
    const { parseHelperWhere, parseHelpers } = await d.ssr('/src/v2/data/model-kinds.ts');
    assert.equal(parseHelperWhere('processor'), 'processor');
    assert.equal(parseHelperWhere('Processor'), 'processor');
    assert.equal(parseHelperWhere('cards'), 'cards');
    assert.equal(parseHelperWhere('AI chip'), 'aiChip');
    assert.equal(parseHelperWhere('  ai chip '), 'aiChip');
    for (const bad of ['cards (swap)', 'gpu0', 'secret-rack', '', null, undefined, 42]) {
      assert.equal(parseHelperWhere(bad), null, `rejects unknown where: ${String(bad)}`);
    }
    const parsed = parseHelpers({ helpers: [{ name: 'A', roles: ['draws'], state: 'ready', where: 'cards (swap)', usedBy: ['novie'] }] });
    assert.equal(parsed[0].where, null);
  });

  const whereHelpers = {
    helpers: [
      { name: 'Voice', roles: ['voiceOut'], state: 'waiting', where: 'processor', usedBy: ['novie'] },
      { name: 'Painter', roles: ['draws'], state: 'waiting', where: 'cards', usedBy: ['novie'] },
      { name: 'Router', roles: ['router'], state: 'ready', where: 'AI chip', usedBy: ['novie'] },
      // Planted fault: unknown `where` -> show nothing, never the raw word.
      { name: 'Mystery', roles: ['music'], state: 'waiting', where: 'quantum-box', usedBy: ['novie'] },
    ],
  };

  // English
  await page({ helpers: whereHelpers }, async (t) => {
    await t.home();
    await t.click(t.q('[data-home-act=novie]'));
    assert.deepEqual(t.qa('[data-home-novie] li').map(t.say), [
      'VoiceProcessorStarts when needed',
      'PainterGraphics cardsStarts when needed',
      'RouterAI chipReady',
      'MysteryStarts when needed',
    ]);
    assert.doesNotMatch(t.text(), /quantum-box/, 'unknown where must never appear');
    assert.equal(t.qa('[data-home-novie] [data-helper-where]').length, 3);
  });

  // German
  const prefs = await server.ssrLoadModule('/src/shared/user-preferences.ts');
  const reg = await server.ssrLoadModule('/src/v2/i18n/registry.ts');
  await server.ssrLoadModule('/src/v2/i18n/engine/index.ts');
  prefs.applyPreferencesLocally({ locale: 'de-DE' });
  await reg.whenReady('de-DE', 8000);
  try {
    await page({ helpers: whereHelpers }, async (t) => {
      await t.home();
      await t.click(t.q('[data-home-act=novie]'));
      assert.deepEqual(t.qa('[data-home-novie] li').map(t.say), [
        'VoiceProzessorStartet bei Bedarf',
        'PainterGrafikkartenStartet bei Bedarf',
        'RouterKI-ChipBereit',
        'MysteryStartet bei Bedarf',
      ]);
      assert.doesNotMatch(t.text(), /quantum-box|processor|AI chip|cards/);
    });
  } finally {
    prefs.applyPreferencesLocally({ locale: 'en-GB' });
  }
});
