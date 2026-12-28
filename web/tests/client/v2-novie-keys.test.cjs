'use strict';
// "Add this device" to Novie (src/v2/data/novie-keys.ts, surfaces/NovieKeys.tsx): what the new device shows and for how long, what the one that opens her asks and never fills in,
// that an older door offers nothing, and that every device says that a key was added until he has read it. A made-up server; no network, no real passkey.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const soon = (ms = 300000) => new Date(Date.now() + ms).toISOString();
const HAND = { ask: null, name: null, at: null, noted: true };
const PC = { ask: 'k_1', name: 'Edge, Windows', since: soon(0), until: soon() };
const ADDED = { ask: 'k_1', name: 'Edge, Windows', at: '2026-12-31T15:01:12Z', noted: false };
const refuse = (code, more = {}, status = 409) => new Response(JSON.stringify({ event: 'error', code, retry_after: null, ...more }), { status });
const tick = async (n = 10) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };

/** The server as the page sees it. `says['/key ask']` answers that step instead of the good answer. */
function madeUp({ unlocked = true, keys = { most: 8, asking: null, list: [HAND] } } = {}) {
  const she = { unlocked, keys, state: 'waiting', runs: [], down: false }, says = {}, asked = [], touches = [], made = [], waits = [];
  let clock = 0;
  const answers = {
    can: () => ({ can: true }), make: () => ({ token: 't_1', options: { user: { id: 'own' } } }), ask: () => ({ ask: 'k_1', number: '482913', until: soon() }),
    wait: () => ({ state: she.state }), drop: () => ({ state: 'over' }), begin: () => ({ challenge_id: 'c_1', options: { for: 'add-key' } }),
    answer: () => { she.keys = { ...she.keys, asking: null, list: [ADDED, ...she.keys.list] }; return { name: 'Edge, Windows', at: ADDED.at, count: 2 }; },
    refuse: () => { she.keys = { ...she.keys, asking: null }; return { refused: true }; }, noted: () => ({ noted: true }),
  };
  const deps = {
    fetch: async (url, init = {}) => {
      const p = url.replace('/api/novie-tab', ''), body = init.body ? JSON.parse(init.body) : undefined;
      asked.push({ p, body, keepalive: init.keepalive });
      if (she.down) throw new TypeError('Failed to fetch');
      const special = says[`${p}${body?.step ? ` ${body.step}` : ''}`];
      if (special) return special(body);
      const ok = (v) => new Response(JSON.stringify(v), { status: 200 });
      if (p === '/status') return ok(she.unlocked ? { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: she.runs, waiting: [], approval: she.approval ?? null, ...(she.keys ? { keys: she.keys } : {}) } : { unlocked: false });
      if (p.startsWith('/history')) return ok({ messages: [], older: null });
      if (p === '/unlock') { if (body.step === 'begin') return ok({ challenge_id: 'c_0', options: { for: 'unlock' } }); she.unlocked = true; return ok({ until: soon() }); }
      if (p === '/key') return ok(answers[body.step](body));
      return refuse('not_found');
    },
    touch: async (options) => { touches.push(options); if (she.noTouch) throw Object.assign(new Error('no'), { name: she.noTouch }); return { id: 'k' }; },
    make: async (options) => {
      made.push(options);
      if (she.noMake) throw Object.assign(new Error('no'), { name: she.noMake });
      return { id: 'new', rawId: 'new', type: 'public-key', clientExtensionResults: {}, response: { clientDataJSON: 'c', attestationObject: 'a', publicKey: 'NAMED', publicKeyAlgorithm: -7, transports: ['internal'] } };
    },
    uuid: () => 'id', tab: () => 't1', now: () => Date.now() + clock, visible: () => she.hidden !== true,
    later: (fn, ms) => { const w = { fn, ms, off: false }; waits.push(w); return () => { w.off = true; }; },
    opening: { take: () => false, still: () => false },
  };
  const steps = (name) => asked.filter((a) => a.p === '/key' && (!name || a.body.step === name)).map((a) => a.body);
  /** The next look at what became of the request. */
  const look = async (ms = 0) => { clock += ms; const w = waits.filter((x) => !x.off && x.ms === 2000).pop(); assert.ok(w, 'nobody looks'); w.off = true; await w.fn(); await tick(); };
  return { she, says, asked, touches, made, waits, deps, steps, look, later: (ms) => { clock += ms; } };
}
const load = async (d, m) => { d.w.PublicKeyCredential = function PublicKeyCredential() {}; const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts'); return new NovieTab('u1', m.deps); };
/** Her page, mounted with a made-up tab. */
async function page(d, m) {
  const tab = await load(d, m), { NovieChat } = await d.ssr('/src/v2/surfaces/NovieChat.tsx');
  await d.mount(d.React.createElement(NovieChat, { tab }));
  await d.waitFor(() => d.q(`[data-novie-tab="${m.she.unlocked ? 'open' : 'locked'}"]`), { what: 'her page' });
  return tab;
}
/** A device that doesn't open her, after its passkey came to nothing. */
async function stuck(d, m) {
  m.she.noTouch = 'NotAllowedError';
  const tab = await page(d, m);
  await d.click(d.q('[data-novie-unlock]'));
  await d.waitFor(() => d.q('[data-novie-key]'), { what: 'the reason' });
  return tab;
}

test('the new device shows its number, looks every two seconds, and one touch unlocks once it is added', () => withDom(server, {}, async (d) => {
  const m = madeUp({ unlocked: false });
  await stuck(d, m);
  const add = await d.waitFor(() => d.q('[data-novie-add]'), { what: 'the offer' });
  assert.ok(d.q('[data-novie-phone]').compareDocumentPosition(add) & 4, 'the phone comes first');
  await d.click(add);
  await d.waitFor(() => d.q('[data-novie-number]'), { what: 'the number' });
  assert.equal(d.q('[data-novie-number]').textContent, '482 913');
  assert.match(d.q('[data-novie-adding="waiting"]').textContent, /The number is 4 8 2 9 1 3\./);
  assert.match(d.q('[data-novie-adding="waiting"] [role="timer"]').textContent, /(5:00|4:5\d)/);
  assert.equal(!!d.q('[data-novie-unlock]'), false, 'nothing to unlock with yet');
  // The server checks the registration itself: a key the browser also names is not sent.
  const [ask] = m.steps('ask');
  assert.deepEqual(ask.credential, { id: 'new', rawId: 'new', type: 'public-key', response: { clientDataJSON: 'c', attestationObject: 'a' } });
  assert.equal(JSON.stringify(m.asked).includes('NAMED'), false);
  assert.equal(ask.token, 't_1');
  await d.act(() => m.look());
  assert.equal(m.steps('wait').length, 1);
  assert.ok(d.q('[data-novie-number]'), 'it waits');
  m.she.state = 'added';
  await d.act(() => m.look());
  assert.equal(!!d.q('[data-novie-number]'), false);
  assert.match(d.q('[data-novie-adding="added"]').textContent, /was added/);
  assert.equal(m.waits.filter((w) => !w.off && w.ms === 2000).length, 0, 'nobody looks any more');
  // The touch after it can come to nothing too, and that is said.
  assert.equal(d.q('.nt-why').textContent, '', 'the reason from before is gone');
  await d.click(d.q('[data-novie-unlock]'));
  await d.waitFor(() => /Still locked/.test(d.q('.nt-why').textContent), { what: 'why it stays locked' });
  assert.ok(d.q('[data-novie-adding="added"]'));
  m.she.noTouch = null;
  await d.click(d.q('[data-novie-unlock]'));
  await d.waitFor(() => d.q('[data-novie-tab="open"]'), { what: 'her talk' });
  assert.equal(!!d.q('[data-novie-adding]'), false);
  for (const store of [d.w.localStorage, d.w.sessionStorage]) assert.equal(JSON.stringify({ ...store }).includes('482913'), false, 'the number is written down nowhere');
}));

test('refused, over and taken back are told apart, and a hidden page asks nothing', () => withDom(server, {}, async (d) => {
  const m = madeUp({ unlocked: false }), tab = await load(d, m), how = () => tab.keys.snapshot().mine?.how;
  await tab.keys.add();
  m.she.hidden = true;
  await m.look();
  assert.equal(m.steps('wait').length, 0);
  m.she.hidden = false;
  m.she.state = 'over';
  await m.look();
  assert.equal(how(), 'refused', 'long before its time');
  m.she.state = 'waiting';
  await tab.keys.add();
  m.she.state = 'over';
  await m.look(300000);
  assert.equal(how(), 'over');
  // No line: it goes on looking, and gives up only when the time is over in any case.
  m.she.state = 'waiting';
  await tab.keys.add();
  m.she.down = true;
  await m.look();
  assert.equal(how(), 'waiting');
  await m.look(310000);
  assert.equal(how(), 'over');
  m.she.down = false;
  await tab.keys.add();
  tab.keys.leave();
  await tick();
  assert.deepEqual([how(), m.steps('drop')], [undefined, [{ step: 'drop', ask: 'k_1' }]]);
  // A page that goes away takes its request with it, so the next one doesn't have to wait.
  await tab.keys.add();
  d.w.dispatchEvent(new d.w.Event('pagehide'));
  await tick();
  assert.deepEqual([m.steps('drop').length, m.asked.at(-1).keepalive], [2, true]);
}));

test('why this device was not added, in words, with the time', () => withDom(server, {}, async (d) => {
  const m = madeUp({ unlocked: false });
  await stuck(d, m);
  const add = () => d.waitFor(() => d.q('[data-novie-add]'), { what: 'the offer' });
  for (const [code, more, says] of [['busy', { retry_after: 200 }, /Another device is asking right now\. Try again in 4 minutes/], ['too_many', { retry_after: 900 }, /locked for now\. Try again in 15 minutes/], ['key_known', {}, /already opens Novie/], ['keys_full', {}, /no room for another key/], ['touch_refused', {}, /wasn’t accepted/], ['challenge_over', {}, /took too long/], ['door_failed', {}, /Something went wrong/]]) {
    m.says['/key ask'] = () => refuse(code, more);
    await d.click(await add());
    await d.waitFor(() => says.test(d.q('[data-novie-adding="offered"] [role="alert"]')?.textContent ?? ''), { what: code });
  }
  for (const [name, says] of [['NotAllowedError', /No passkey was made/], ['SecurityError', /couldn’t make a passkey/]]) {
    m.she.noMake = name;
    await d.click(await add());
    await d.waitFor(() => says.test(d.q('[data-novie-adding="offered"] [role="alert"]')?.textContent ?? ''), { what: name });
  }
}));

test('an older door, a browser without passkeys and a door that says nothing offer nothing', () => withDom(server, {}, async (d) => {
  const m = madeUp({ unlocked: false });
  m.says['/key can'] = () => new Response('{"can":false}');
  await stuck(d, m);
  await d.settle(50);
  assert.equal(m.steps('can').length > 0, true);
  assert.equal(!!d.q('[data-novie-add]'), false);
  m.says['/key can'] = () => refuse('away', {}, 503);
  await d.click(d.q('[data-novie-unlock]'));
  await d.settle(50);
  assert.equal(!!d.q('[data-novie-add]'), false);

  const open = madeUp({ keys: null }), tab = await load(d, open);
  await tab.open();
  tab.keys.show();
  assert.deepEqual([tab.snapshot().at, tab.keys.snapshot().keys, tab.keys.snapshot().asking, tab.keys.snapshot().listed], ['open', null, null, false]);
  await tab.keys.glance(0);
  assert.equal(open.asked.length, 2, 'and nothing more is asked');
}));

test('the device that opens her asks for the number and never has it itself', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: { ...PC, name: 'PC\u202e <b>x</b>' }, list: [HAND] } });
  await page(d, m);
  const card = await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the card' }), box = () => d.q('[data-novie-new-number]');
  assert.match(card.textContent, /A new device wants to open Novie\./);
  assert.match(card.textContent, /only if that device is in your hand right now/);
  assert.match(card.querySelector('[data-novie-new-key]').textContent, /^You are adding a new key “PC<U\+202E> <b>x<\/b>”\./);
  assert.match(card.textContent, /Unlocking Novie never asks for a number\. If you only want to unlock her, press “No, that isn’t me”\./);
  assert.equal(d.q('[data-novie-new-no]').textContent, 'No, that isn’t me', 'the button it names');
  assert.equal(card.querySelector('bdi').textContent, 'PC<U+202E> <b>x</b>', 'foreign words, as plain text, apart from the page’s own');
  assert.equal(!!card.querySelector('b'), false);
  assert.deepEqual([box().value, box().getAttribute('autocomplete'), box().getAttribute('inputmode')], ['', 'off', 'numeric']);
  await d.click(d.q('[data-novie-new-yes]'));
  assert.match(card.querySelector('[role="alert"]').textContent, /six digits/, 'without a number it says so');
  // Not six digits: said here, and nobody is asked.
  await d.setValue(box(), '4829');
  await d.click(d.q('[data-novie-new-yes]'));
  assert.match(card.querySelector('[role="alert"]').textContent, /six digits/);
  assert.equal(m.steps().length, 0);
  for (const [left, says] of [[2, /2 tries left/], [1, /One try left/]]) {
    m.says['/key begin'] = () => refuse('wrong_number', { left });
    await d.setValue(box(), '111 111');
    await d.click(d.q('[data-novie-new-yes]'));
    await d.waitFor(() => says.test(card.querySelector('[role="alert"]').textContent), { what: `${left} left` });
    assert.equal(box().value, '', 'typed anew');
    assert.equal(d.w.document.activeElement === box(), true, 'and the box is ready for it');
  }
  assert.equal(m.touches.length, 0, 'no touch for a wrong number');
  delete m.says['/key begin'];
  // A touch that he breaks off adds nothing, and what he typed stays.
  m.she.noTouch = 'NotAllowedError';
  await d.setValue(box(), '482 913');
  await d.click(d.q('[data-novie-new-yes]'));
  await d.waitFor(() => /Nothing was added/.test(card.querySelector('[role="alert"]').textContent), { what: 'nothing added' });
  assert.deepEqual([box().value, m.steps('answer').length], ['482 913', 0]);
  m.she.noTouch = null;
  await d.click(d.q('[data-novie-new-yes]'));
  await d.waitFor(() => d.q('[data-novie-key-added]'), { what: 'the notice' });
  assert.deepEqual(m.steps('begin').at(-1), { step: 'begin', ask: 'k_1', number: '482913' });
  assert.deepEqual(m.steps('answer'), [{ step: 'answer', ask: 'k_1', challenge_id: 'c_1', credential: { id: 'k' } }]);
  assert.equal(!!d.q('[data-novie-new-device]'), false);
}));

test('nothing is added before the end of the card was in view, not with Enter either; "No" works before that too', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } });
  d.w.endAt = 5000; // far below what he sees
  global.IntersectionObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.cb([{ target: el, isIntersecting: el.hasAttribute('data-request-start') }]); } unobserve() {} disconnect() {} };
  await page(d, m);
  const card = await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the card' });
  await d.setValue(d.q('[data-novie-new-number]'), '482913');
  assert.equal(d.q('[data-novie-new-yes]').disabled, true);
  await d.act(async () => { card.querySelector('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
  await d.settle(50);
  assert.equal(m.steps('begin').length, 0, 'nobody was asked');
  await d.click(d.q('[data-novie-new-no]'));
  assert.deepEqual(m.steps('refuse'), [{ step: 'refuse', ask: 'k_1' }]);
}));

test('Enter in the box adds the device as the button does', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } });
  await page(d, m);
  const card = await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the card' });
  await d.setValue(d.q('[data-novie-new-number]'), '482913');
  await d.act(async () => { card.querySelector('form').dispatchEvent(new d.w.Event('submit', { bubbles: true, cancelable: true })); });
  await d.waitFor(() => d.q('[data-novie-key-added]'), { what: 'the notice' });
  assert.equal(m.steps('answer').length, 1);
}));

test('three wrong numbers end the card and say for how long; "No" is one press without a touch', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } });
  const tab = await page(d, m);
  await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the card' });
  m.says['/key begin'] = () => refuse('too_many', { retry_after: 900 }, 429);
  await d.setValue(d.q('[data-novie-new-number]'), '111111');
  await d.click(d.q('[data-novie-new-yes]'));
  const over = await d.waitFor(() => d.q('[data-novie-new-over]'), { what: 'the end' });
  assert.match(over.textContent, /Too many tries.*15 minutes/);
  assert.equal(!!d.q('[data-novie-new-device]'), false);
  await d.click(over.querySelector('button'));
  assert.equal(!!d.q('[data-novie-new-over]'), false);

  m.she.keys = { most: 8, asking: { ...PC, ask: 'k_2' }, list: [HAND] };
  await d.act(() => tab.open());
  await d.click(await d.waitFor(() => d.q('[data-novie-new-no]'), { what: 'the next card' }));
  await d.waitFor(() => !d.q('[data-novie-new-device]'), { what: 'no card' });
  assert.deepEqual([m.steps('refuse'), m.touches.length], [[{ step: 'refuse', ask: 'k_2' }], 0]);
  // An older look, still on its way, doesn't bring it back.
  m.she.keys = { most: 8, asking: { ...PC, ask: 'k_2' }, list: [HAND] };
  await d.act(() => tab.open());
  assert.equal(!!d.q('[data-novie-new-device]'), false);
}));

test('a touch for one device never goes to the next one, and a line that broke is looked after', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } }), tab = await load(d, m);
  await tab.open();
  m.deps.touch = async () => { m.she.keys = { most: 8, asking: { ...PC, ask: 'k_2' }, list: [HAND] }; await tab.open(); return { id: 'k' }; };
  await tab.keys.confirm('482913');
  assert.deepEqual([m.steps('answer').length, tab.keys.snapshot().asking.ask, tab.keys.snapshot().busy], [0, 'k_2', false]);

  // The answer never came, and it was added all the same.
  m.deps.touch = async () => ({ id: 'k' });
  m.says['/key answer'] = () => { m.she.keys = { most: 8, asking: null, list: [{ ...ADDED, ask: 'k_2' }, HAND] }; throw new TypeError('Failed to fetch'); };
  await tab.keys.confirm('482913');
  const after = tab.keys.snapshot();
  assert.deepEqual([after.asking, after.why, after.keys.list.length], [null, null, 2]);

  // The unlock is over in the middle of it: locked, and nothing of her keys stays on the page.
  m.she.keys = { most: 8, asking: { ...PC, ask: 'k_3' }, list: [HAND] };
  await tab.open();
  m.says['/key begin'] = () => refuse('locked', {}, 423);
  await tab.keys.confirm('482913');
  assert.deepEqual([tab.snapshot().at, tab.keys.snapshot().keys, tab.keys.snapshot().asking], ['locked', null, null]);
}));

test('a request that ran out is said once; one that was added elsewhere is not called over', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } }), tab = await load(d, m);
  await tab.open();
  m.she.keys = { most: 8, asking: null, list: [HAND] };
  await tab.open();
  assert.equal(tab.keys.snapshot().why.code, 'not_found');
  tab.keys.leaveCard();
  await tab.open();
  assert.equal(tab.keys.snapshot().why, null);
  m.she.keys = { most: 8, asking: { ...PC, ask: 'k_4' }, list: [HAND] };
  await tab.open();
  m.she.keys = { most: 8, asking: null, list: [{ ...ADDED, ask: 'k_4' }, HAND] };
  await tab.open();
  assert.equal(tab.keys.snapshot().why, null);
}));

test('a new device is seen also while she answers', () => withDom(server, {}, async (d) => {
  const m = madeUp(), tab = await load(d, m);
  const off = tab.subscribe(() => {});
  await tab.open();
  m.deps.fetch = ((was) => async (url, init) => (url.endsWith('/send') ? new Response(new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode('data: {"event":"accepted","run":"r_1"}\n\n')); } })) : was(url, init)))(m.deps.fetch);
  tab.type('Hello');
  void tab.send();
  await tick();
  assert.equal(tab.snapshot().live.run, 'r_1');
  m.she.keys = { most: 8, asking: PC, list: [HAND] };
  await tab.glance(); await tick();
  assert.equal(tab.keys.snapshot().asking, null, 'not at every turn');
  m.later(20000);
  await tab.glance(); await tick();
  assert.equal(tab.keys.snapshot().asking.ask, 'k_1');
  assert.equal(tab.snapshot().live.run, 'r_1', 'and her answer goes on');
  off();
}));

test('every device says that a key was added until he has read it, and the list holds all of them', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: null, list: [ADDED, { ...ADDED, ask: 'k_0', name: null, noted: true }, HAND] } });
  const tab = await page(d, m), { useHer } = await d.ssr('/src/v2/data/novie-mood.ts');
  assert.equal(typeof useHer, 'function');
  const notice = await d.waitFor(() => d.q('[data-novie-key-added]'), { what: 'the notice' });
  assert.match(notice.textContent, /A new key was added to her door/);
  assert.match(notice.textContent, /Edge, Windows/);
  assert.match(notice.textContent, /31 Dec 2026/);
  assert.match(notice.textContent, /remove it on Novie’s machine/);
  m.says['/key noted'] = () => refuse('away', {}, 503);
  await d.click(d.q('[data-novie-key-read]'));
  await d.act(() => tab.open());
  assert.ok(d.q('[data-novie-key-added]'), 'what her door hasn’t heard is not read');
  delete m.says['/key noted'];
  await d.click(d.q('[data-novie-key-read]'));
  await d.act(() => tab.open());
  assert.equal(!!d.q('[data-novie-key-added]'), false, 'also when an older look comes after it');
  assert.deepEqual(m.steps('noted').at(-1), { step: 'noted', ask: 'k_1' });

  await d.act(async () => { tab.keys.show(); });
  const list = await d.waitFor(() => d.q('[data-novie-keys]'), { what: 'the list' });
  assert.match(list.textContent, /3 passkeys open her\. There is room for 8\./);
  assert.deepEqual([...list.querySelectorAll('li')].map((li) => li.textContent), ['Edge, WindowsAdded on 31 Dec 2026', 'A device without a nameAdded on 31 Dec 2026', 'Set up on Novie’s machineNo day was noted']);
  assert.match(list.textContent, /removed on Novie’s machine, not here/);
}));

test('her question comes first: the card of a new device waits behind it', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } });
  m.she.runs = ['r_1'];
  m.she.approval = { run: 'r_1', request: 'a_1', generation: 1, command: 'ls', reason: 'looks', choices: ['once', 'deny'], expires: soon() };
  await page(d, m);
  await d.waitFor(() => d.q('[data-novie-ask]'), { what: 'her question' });
  assert.equal(!!d.q('[data-novie-new-device]'), false);
}));

test('on a phone the card stands on an open list, never behind it, and goes back to the page with it', () => withDom(server, {}, async (d) => {
  d.w.innerWidth = 390;
  const m = madeUp(), list = { thing: 'h_shed000001', rev: 1, look: { title: 'Garden shed', parts: [{ kind: 'list', name: 'items' }] }, values: { items: [{ text: 'Four posts', done: false }] }, by: 'her', at: soon(0), back: false, last: { added: ['Four posts'], removed: [], ticked: [], unticked: [] } };
  m.says['/things'] = () => new Response(JSON.stringify({ things: [list] }));
  m.says['/thing?thing=h_shed000001'] = () => new Response(JSON.stringify(list));
  const tab = await page(d, m);
  await d.act(async () => { tab.things.openThing('h_shed000001'); });
  const sheet = await d.waitFor(() => d.q('[data-novie-thing-pane="sheet"]'), { what: 'the list' });
  m.she.keys = { most: 8, asking: PC, list: [HAND] };
  await d.act(() => tab.open());
  await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the card' });
  assert.equal(d.qa('[data-novie-new-device]').length, 1);
  assert.equal(sheet.contains(d.q('[data-novie-new-device]')), true);
  await d.act(async () => { tab.things.closeThing(); });
  await d.waitFor(() => !d.q('[data-novie-thing-pane]') && d.q('.nt [data-novie-new-device]'), { what: 'the card on the page' });
  assert.equal(d.qa('[data-novie-new-device]').length, 1);
}));

test('her own question stands on an open list too, before the device, and on the page once the list is closed', () => withDom(server, {}, async (d) => {
  d.w.innerWidth = 390;
  const m = madeUp(), list = { thing: 'h_shed000001', rev: 1, look: { title: 'Garden shed', parts: [{ kind: 'list', name: 'items' }] }, values: { items: [{ text: 'Four posts', done: false }] }, by: 'her', at: soon(0), back: false, last: { added: ['Four posts'], removed: [], ticked: [], unticked: [] } };
  m.says['/things'] = () => new Response(JSON.stringify({ things: [list] }));
  m.says['/thing?thing=h_shed000001'] = () => new Response(JSON.stringify(list));
  m.says['/approval answer'] = () => { m.she.approval = null; m.she.runs = []; return new Response('{"choice":"deny"}'); };
  const tab = await page(d, m), where = (what) => [d.qa(`[data-novie-thing-pane] [data-novie-${what}]`).length, d.qa(`.nt [data-novie-${what}]`).length];
  await d.act(async () => { tab.things.openThing('h_shed000001'); });
  await d.waitFor(() => d.q('[data-novie-thing-pane="sheet"]'), { what: 'the list' });
  m.she.runs = ['r_1'];
  m.she.approval = { run: 'r_1', request: 'a_1', generation: 1, command: 'ls', reason: 'looks', choices: ['once', 'deny'], expires: soon() };
  m.she.keys = { most: 8, asking: PC, list: [HAND] };
  await d.act(() => tab.open());
  assert.deepEqual([where('ask'), where('new-device')], [[1, 0], [0, 0]]);
  await d.act(async () => { tab.things.closeThing(); });
  await d.waitFor(() => !d.q('[data-novie-thing-pane]'), { what: 'the page' });
  assert.deepEqual([where('ask'), where('new-device')], [[0, 1], [0, 0]]);
  await d.act(async () => { tab.things.openThing('h_shed000001'); });
  await d.click(await d.waitFor(() => d.q('[data-novie-thing-pane] [data-novie-deny]'), { what: 'her question on the list again' }));
  await d.waitFor(() => d.q('[data-novie-new-device]'), { what: 'the device' });
  assert.deepEqual([where('ask'), where('new-device')], [[0, 0], [1, 0]]);
  await d.act(async () => { tab.things.closeThing(); });
  await d.waitFor(() => !d.q('[data-novie-thing-pane]') && d.q('.nt [data-novie-new-device]'), { what: 'the page again' });
}));

/** On a phone, with a list of theirs open. */
async function overList(d) {
  d.w.innerWidth = 390;
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } }), list = { thing: 'h_shed000001', rev: 1, look: { title: 'Garden shed', parts: [{ kind: 'list', name: 'items' }] }, values: { items: [{ text: 'Four posts', done: false }] }, by: 'her', at: soon(0), back: false, last: { added: ['Four posts'], removed: [], ticked: [], unticked: [] } };
  m.says['/things'] = () => new Response(JSON.stringify({ things: [list] }));
  m.says['/thing?thing=h_shed000001'] = () => new Response(JSON.stringify(list));
  const tab = await page(d, m), show = async (open) => { await d.act(async () => { if (open) tab.things.openThing('h_shed000001'); else tab.things.closeThing(); }); await d.waitFor(() => !!d.q('[data-novie-thing-pane]') === open, { what: open ? 'the list' : 'the page' }); };
  return { m, tab, show, box: () => d.q('[data-novie-new-number]') };
}

test('what he has typed moves with the card, onto the list and back, also past a question of hers', () => withDom(server, {}, async (d) => {
  const { m, tab, show, box } = await overList(d);
  await d.waitFor(box, { what: 'the card' });
  await d.setValue(box(), '482');
  await show(true);
  assert.equal(box().value, '482');
  await d.setValue(box(), '482 9');
  m.she.runs = ['r_1'];
  m.she.approval = { run: 'r_1', request: 'a_1', generation: 1, command: 'ls', reason: 'looks', choices: ['once', 'deny'], expires: soon() };
  m.says['/approval answer'] = () => { m.she.approval = null; m.she.runs = []; return new Response('{"choice":"deny"}'); };
  await d.act(() => tab.open());
  assert.equal(!!box(), false);
  await d.click(d.q('[data-novie-thing-pane] [data-novie-deny]'));
  await d.waitFor(box, { what: 'the card again' });
  assert.equal(box().value, '482 9');
  await show(false);
  assert.equal(box().value, '482 9');
  assert.notEqual(d.w.document.activeElement?.hasAttribute('data-novie-new-number'), true, 'a card that has only moved doesn’t take the focus');
}));

test('a number that was typed for one device is not there for the next one', () => withDom(server, {}, async (d) => {
  const m = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } }), tab = await page(d, m), box = () => d.q('[data-novie-new-number]');
  await d.waitFor(box, { what: 'the card' });
  await d.setValue(box(), '482913');
  m.she.keys = { most: 8, asking: { ...PC, ask: 'k_2', name: 'Another' }, list: [HAND] };
  await d.act(() => tab.open());
  assert.match(d.q('[data-novie-new-device]').textContent, /Another/);
  assert.deepEqual([box().value, tab.keys.snapshot().typed], ['', '']);
}));

test('a sign-out ends all of it: no number, no key and nobody who still looks', () => withDom(server, {}, async (d) => {
  const m = madeUp({ unlocked: false }), tab = await load(d, m);
  await tab.keys.add();
  assert.equal(tab.keys.snapshot().mine.how, 'waiting');
  tab.close();
  assert.deepEqual([tab.keys.snapshot().mine, tab.keys.snapshot().keys, m.waits.filter((w) => !w.off && w.ms === 2000).length], [null, null, 0]);
  const asked = m.asked.length;
  await tab.keys.add(); await tab.keys.glance(0); await tick();
  assert.equal(m.asked.length, asked, 'nothing more is asked');
  const open = madeUp({ keys: { most: 8, asking: PC, list: [HAND] } }), his = await load(d, open);
  await his.open();
  his.close();
  assert.deepEqual([his.keys.snapshot().keys, his.keys.snapshot().asking], [null, null]);
}));
