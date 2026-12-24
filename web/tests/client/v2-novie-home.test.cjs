'use strict';
// Noevia opens on Novie (shell/novie-home.ts): one answer of the server decides the start page, the order and the names. And the one moment in which her page may
// ask for the passkey by itself (shell/novie-opening.ts, data/novie-tab.ts), with each of Security's limits. Made-up servers; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const soon = () => new Date(Date.now() + 300000).toISOString();
const SUMMARY = { needsYou: 0, unread: 0, running: 0, since: 1, away: { finished: 0, outputs: 0, needs: 0, lines: [] }, agent: { name: 'x', status: 'idle', last: null } };
const refuse = (code, status) => new Response(JSON.stringify({ event: 'error', code, retry_after: null }), { status });

/** The whole app. `flags`: the server's switches (a promise: it has not answered yet); `she`: what her door says. */
async function app({ flags = { agents: true, novieTab: true }, phone = true, hash = '', store = {}, she = {}, sees, agentsSaid = false }, fn) {
  const status = { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, ...she };
  const handler = (p) => {
    if (sees) { const own = sees(p); if (own !== undefined) return own; }
    if (p === '/api/workspace') return { projects: [], freeChats: [] };
    if (p === '/api/features') return Promise.resolve(flags).then((f) => ({ flags: f, features: [] }));
    if (p.startsWith('/api/agents/summary')) return SUMMARY;
    if (p.startsWith('/api/agents/runs')) return { runs: [{ id: 'r1', title: 'Seeds for spring', channel: 'tasks', state: 'needs-input', createdAt: 1, archived: false }] };
    if (p.startsWith('/api/agents/feed')) return { items: [], next: null };
    if (p === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
    if (p === '/api/channels') return { channels: [{ id: 'ch1', name: 'garden' }] };
    if (p.startsWith('/api/code/active')) return { tasks: [], total: 0 };
    if (p === '/app/novies-place/') return { ok: true };
    if (p === '/api/novie-tab/status') return status.unlocked ? status : { unlocked: false };
    if (p.startsWith('/api/novie-tab/history')) return { messages: [{ message: 'm1', at: soon(), who: 'him', text: 'Hello', cut: false, pictures: 0 }, { message: 'm2', at: soon(), who: 'novie', text: 'Hi there.', cut: false, pictures: 0 }], older: null };
    return undefined;
  };
  await withDom(server, { role: 'admin', hash, handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: (phone && q === '(max-width: 767px)') || q === '(prefers-reduced-motion: reduce)', addEventListener() {}, removeEventListener() {} });
    for (const [k, v] of Object.entries(store)) d.w.localStorage.setItem(k, JSON.stringify(v));
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams();
    const load = async (file, name) => (await d.ssr(`/src/v2/${file}`))[name];
    const E = d.React.createElement;
    const around = [await load('lib/unfinished.tsx', 'UnfinishedProvider'), await load('data/workspace.tsx', 'WorkspaceProvider'), await load('data/active-tasks.tsx', 'ActiveTasksProvider'), await load('data/agents-availability.tsx', 'AgentsAvailabilityProvider')];
    const { AgentsAvailabilityOverride: Said } = await d.ssr('/src/v2/data/agents-availability.tsx');
    if (agentsSaid) around[3] = ({ children }) => E(Said, { value: { available: true, settled: true } }, children);
    await d.mount(around.reduceRight((child, P) => E(P, null, child), E(await load('shell/AppShell.tsx', 'AppShell'))));
    await d.settle(500);
    const user = Object.keys(d.w.localStorage).find((k) => k.startsWith('noevia.v2.startsWith.'));
    // Its waits (she sleeps for minutes) must not keep the test open.
    try { await fn(d, { user }); } finally { (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams(); }
  });
}
const bar = (d) => d.qa('[data-phone-tabs] :is([data-phone-tab], [data-tab-kept])').map((b) => b.dataset.phoneTab ?? 'kept');
const names = (d) => d.qa('[data-phone-tabs] button').map((b) => b.querySelector('svg ~ span, .tab-lit-icon ~ span').textContent);
const slim = (d) => d.qa('[data-slim-menu] > a').map((b) => b.dataset.mode);

test('with her: opens on the talk, and the bar is Diary, Chat, Novie, Settings', async () => {
  await app({}, async (d) => {
    assert.equal(d.w.location.hash, '#/agents');
    await d.waitFor(() => d.q('[data-novie-tab="open"]'), { what: 'the talk' });
    assert.match(d.text(), /Hi there\./);
    assert.ok(d.q('[data-novie-box]'), 'the box is there');
    assert.deepEqual(bar(d), ['diary', 'classic', 'agent', 'settings']);
    assert.equal(names(d)[2], 'Novie');
    assert.equal(d.requests.filter((r) => /^\/api\/agents\/(run|reply)/.test(r.path ?? r) && (r.method ?? 'GET') !== 'GET').length, 0);
  });
  await app({ phone: false }, async (d) => {
    assert.equal(d.w.location.hash, '#/agents');
    assert.deepEqual(slim(d), ['agent', 'classic', 'diary', 'make', 'settings'], 'on a computer she is first');
  });
});

test('the last choice of Chat does not keep her from the start page; an address does', async () => {
  let key;
  await app({}, async (d, { user }) => { key = user.replace('startsWith.', 'startMode.'); });
  await app({ store: { [key]: 'classic' } }, async (d) => assert.equal(d.w.location.hash, '#/agents'));
  await app({ hash: '#/diary' }, async (d) => assert.equal(d.w.location.hash, '#/diary'));
  // Without her the choice counts, as today.
  await app({ flags: { agents: true }, store: { [key]: 'classic' } }, async (d) => assert.notEqual(d.w.location.hash, '#/agents'));
});

test('without her everything stays: the old order, names and start page; without an Agents page Chat is in the middle', async () => {
  await app({ flags: { agents: true } }, async (d) => {
    assert.deepEqual(bar(d), ['agent', 'classic', 'diary', 'settings']);
    assert.equal(names(d)[0], 'Agents');
    assert.equal(d.w.location.hash, '#/agents');
    assert.equal(d.q('[data-novie-tab], [data-novie-sign]'), null);
    assert.equal(d.requests.filter((r) => /novie-tab/.test(JSON.stringify(r))).length, 0);
  });
  await app({ flags: {} }, async (d) => {
    assert.deepEqual(bar(d), ['diary', 'classic', 'settings']);
    assert.notEqual(d.w.location.hash, '#/agents');
  });
});

test('until the server has answered nothing is hers and the old page is not drawn; her place is kept if she was there last time', async () => {
  let key;
  await app({}, async (d, { user }) => { key = user; });
  for (const [last, want] of [['novie', ['diary', 'classic', 'kept', 'settings']], [undefined, ['classic', 'diary', 'settings']]]) {
    let say;
    await app({ flags: new Promise((r) => { say = r; }), store: last ? { [key]: last } : {} }, async (d) => {
      assert.deepEqual(bar(d), want);
      assert.doesNotMatch(d.text(), /Novie/);
      assert.equal(d.q('[data-everything-feed], [data-agent-home]'), null);
      say({ agents: true, novieTab: true });
      await d.waitFor(() => d.q('[data-novie-tab="open"]'), { what: 'her page' });
      assert.deepEqual(bar(d), ['diary', 'classic', 'agent', 'settings']);
    });
  }
  // He goes somewhere while the server is asked: that is where he stays.
  let say;
  await app({ flags: new Promise((r) => { say = r; }), store: { [key]: 'novie' } }, async (d) => {
    await d.act(async () => { d.w.location.hash = '#/diary'; });
    await d.settle(100);
    say({ agents: true, novieTab: true });
    await d.waitFor(() => bar(d).includes('agent'), { what: 'her tab' });
    await d.settle(200);
    assert.equal(d.w.location.hash, '#/diary');
  });
  // The old page is known to be there before anybody has said whether it is hers now: it is not drawn meanwhile.
  await app({ flags: new Promise((r) => { say = r; }), hash: '#/agents', agentsSaid: true }, async (d) => {
    assert.equal(d.q('[data-everything-feed], [data-agent-home]'), null);
    say({ agents: true });
    await d.waitFor(() => d.q('[data-everything-feed]'), { what: 'the old page, once it is known to be the one' });
  });
  // What the browser remembers is not an answer: the server says no.
  await app({ flags: { agents: true }, store: { [key]: 'novie' } }, async (d) => {
    assert.equal(JSON.parse(d.w.localStorage.getItem(key)), 'agents', 'and it is remembered so from now on');
    assert.deepEqual(bar(d), ['agent', 'classic', 'diary', 'settings']);
    assert.equal(d.q('[data-novie-tab]'), null);
  });
});

test('her menu holds what is hers and one way to the old tasks; Make is in Chat\'s menu; no agent, run or workflow in it', async () => {
  await app({ flags: { agents: true, novieTab: true, nativeWorkflows: true } }, async (d) => {
    await d.waitFor(() => d.q('main [data-menu-button]'), { what: 'the menu button' });
    await d.click(d.q('main [data-menu-button]'));
    await d.waitFor(() => d.q('[data-phone-menu] [data-rail-list]'), { what: 'the menu' });
    await d.settle(300);
    const menu = d.q('[data-phone-menu]').textContent;
    for (const word of ['Our talk', 'Earlier tasks', 'Stop earlier tasks']) assert.match(menu, new RegExp(word));
    assert.doesNotMatch(menu, /agent|workflow|\bruns?\b|Make/i);
    await d.click(d.q('[data-menu-close]'));
    await d.click(d.q('[data-phone-tab="classic"]'));
    await d.settle(300);
    await d.click(d.q('main [data-menu-button]'));
    await d.settle(300);
    assert.match(d.q('[data-phone-menu]').textContent, /Make/);
  });
});

test('locked: no menu and no state, an empty sun, and what stops the old tasks is on the page', async () => {
  for (const phone of [true, false]) {
    await app({ phone, she: { unlocked: false } }, async (d) => {
      await d.waitFor(() => d.q('[data-novie-tab="locked"]'), { what: 'the locked page' });
      await d.settle(200);
      assert.equal(d.q('.second-menu'), null);
      assert.equal(d.q('main [data-menu-button]'), null);
      assert.equal(d.q('[data-novie-sign]').dataset.novieSign, 'unknown');
      assert.equal(d.q('[data-novie-sign] .novie-sun-lit'), null);
      assert.equal(d.q('[data-novie-sign]').parentElement.textContent, 'Novie', 'nothing is said that nobody knows');
      assert.equal(d.q('.nt-bar small'), null);
      const stop = d.q('.nt-stop [data-agent-stop] button');
      assert.match(stop.textContent, /Stop earlier tasks/);
      await d.click(stop);
      assert.match(d.w.document.body.textContent, /To stop Novie herself, unlock her first/);
    });
    await app({ phone }, async (d) => { await d.waitFor(() => d.q('[data-novie-sign="awake"]'), { what: 'a filled sun' }); assert.ok(d.q('[data-novie-sign] .novie-sun-lit')); assert.match(d.q('[data-novie-sign]').parentElement.textContent, /^Novie, awake$/); });
    await app({ phone, she: { novie: 'asleep', wakes: soon() } }, async (d) => {
      await d.waitFor(() => /Asleep until/.test(d.text()), { what: 'her state' });
      assert.doesNotMatch(d.text(), /Working/);
      assert.equal(d.q('[data-novie-sign]').dataset.novieSign, 'asleep');
      assert.equal(d.q('[data-novie-sign] .novie-sun-lit'), null, 'empty, in her colour');
    });
  }
});

test('what stops says exactly what it stops, and her sign forgets what is too old', async () => {
  const sent = [];
  const handler = (p, method) => {
    if (!p.startsWith('/api/agents/')) return undefined;
    if (method === 'POST') { sent.push(p); return { paused: true, cancelled: 2 }; }
    return { paused: false, fullAuto: false, dailyTokenCap: 0, usedToday: 0, runTokenCap: 0, maxRunSecs: 0 };
  };
  await withDom(server, { role: 'admin', handler }, async (d) => {
    const { tellHer, useHer } = await d.ssr('/src/v2/data/novie-mood.ts');
    const { AgentStopSection } = await d.ssr('/src/v2/shell/Rail.tsx');
    const { NovieHomeContext } = await d.ssr('/src/v2/shell/novie-home.ts');
    const { AgentsAvailabilityOverride } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const E = d.React.createElement;
    let stopped = 0, mood;
    function Mood() { mood = useHer().mood; return null; }
    try {
      await d.mount(E(NovieHomeContext.Provider, { value: { on: true, known: true } }, E(AgentsAvailabilityOverride, { value: { available: true, settled: true } }, E(AgentStopSection, { collapsed: false }), E(Mood))));
      await d.waitFor(() => d.q('[data-agent-stop] button'), { what: 'the button' });
      const says = async (her, button, body) => {
        await d.act(async () => tellHer(her));
        assert.equal(d.q('[data-agent-stop] button').textContent, button);
        await d.click(d.q('[data-agent-stop] button'));
        assert.match(d.w.document.body.textContent, body);
      };
      const her = { at: 'open', mood: 'awake', working: false, running: false, stop: async () => { stopped += 1; } };
      await says({ ...her, at: 'locked', mood: null }, 'Stop earlier tasks', /To stop Novie herself, unlock her first/);
      await d.click(d.byText('button', 'Cancel'));
      await says(her, 'Stop earlier tasks', /none starts until you resume them\. Code goes on\./);
      assert.doesNotMatch(d.w.document.body.textContent, /Novie/);
      await d.click(d.byText('button', 'Cancel'));
      await says({ ...her, running: true }, 'Stop her answer and tasks', /Novie stops the answer she is giving now/);
      await d.click(d.byText('button', 'Stop all'));
      await d.waitFor(() => sent.length === 1, { what: 'the request' });
      assert.equal(stopped, 1);
      assert.equal(mood, 'awake');
      const later = global.setTimeout;
      let forget;
      global.setTimeout = (fn, ms, ...a) => (ms === 180_000 ? (forget = fn, 0) : later(fn, ms, ...a));
      try { await d.act(async () => tellHer({ ...her, mood: 'asleep' })); } finally { global.setTimeout = later; }
      assert.equal(mood, 'asleep');
      await d.act(async () => forget());
      assert.equal(mood, null, 'three minutes without a word of her');
    } finally { tellHer(null); }
  });
});

test('now and then she is asked how she is; not while something else asks, waits or is read', async () => {
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { unlocked: true, opening: false });
    let asked = 0;
    const answer = () => { asked += 1; return new Response(JSON.stringify({ unlocked: true, novie: w.novie ?? 'awake', wakes: null, runs: [], approval: null }), { status: 200 }); };
    w.status = answer;
    await tab.look();
    assert.equal(asked, 0, 'not before the page was opened');
    await tab.open();
    w.novie = 'asleep';
    await tab.look();
    assert.deepEqual([asked, tab.snapshot().mood], [2, 'asleep']);
    await tab.look();
    assert.equal(asked, 2, 'a wait is already there');
    tab.close();
    await tab.look();
    assert.equal(asked, 2);
  });
});

// ── The touch by itself ─────────────────────────────────────────────────────────────────────

const tick = async (n = 10) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };
/** Her page's object, with an opening the test speaks for. */
async function lockedTab(d, over = {}) {
  const { NovieTab, UNLOCK_ASKS } = await d.ssr('/src/v2/data/novie-tab.ts');
  const w = { unlocked: false, approval: null, status: null, opening: true, still: true, now: 1_800_000_000_000, touches: 0, begins: 0, order: [], touch: async () => ({ id: 'k' }), ...over };
  const ok = (v) => new Response(JSON.stringify(v), { status: 200 });
  const deps = {
    fetch: async (url, init = {}) => {
      const p = url.replace('/api/novie-tab', '');
      if (p === '/status') return w.status ? w.status() : ok(w.unlocked ? { unlocked: true, novie: 'awake', wakes: null, runs: [], approval: null } : { unlocked: false, ...(w.approval ? { approval: w.approval } : {}) });
      if (p.startsWith('/history')) return w.history ? w.history() : ok({ messages: [], older: null });
      if (p === '/unlock') { if (JSON.parse(init.body).step === 'begin') { w.begins += 1; w.begin?.(); return ok({ challenge_id: 'c', options: {} }); } if (w.answer) return w.answer(); w.unlocked = true; return ok({ until: soon() }); }
      return refuse('not_found', 409);
    },
    touch: async () => { w.touches += 1; w.order.push(tab.snapshot().unlocking); return w.touch(); },
    uuid: () => 'id', now: () => w.now, later: () => () => {}, visible: () => true,
    opening: { take: () => { const was = w.opening; w.opening = false; return was; }, still: () => w.still },
  };
  const tab = new NovieTab('u1', deps, null, over.asks ?? UNLOCK_ASKS);
  return { tab, w, again: async (more = {}) => { Object.assign(w, { opening: true }, more); const next = new NovieTab('u1', deps, null, over.asks ?? UNLOCK_ASKS); await next.open(); await tick(); return next; } };
}
const no = async () => { throw Object.assign(new Error('no'), { name: 'NotAllowedError' }); };

test('at the opening it asks once by itself, and she is there', async () => {
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d);
    await tab.open(); await tick();
    assert.deepEqual([w.touches, w.order, tab.snapshot().at], [1, [true], 'open'], 'and the page says "Unlocking" while the window is open');
  });
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { asks: 'press' });
    await tab.open(); await tick();
    assert.deepEqual([w.touches, tab.snapshot().at], [0, 'locked'], 'one line turns it off');
  });
});

test('not on coming back, not a second time, not when the twelve hours end', async () => {
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { opening: false });
    await tab.open(); await tab.open(); await tick();
    assert.equal(w.touches, 0, 'coming back is not an opening');
  });
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { unlocked: true });
    await tab.open();
    w.unlocked = false;
    await tab.open(); await tick();
    assert.deepEqual([w.touches, tab.snapshot().at], [0, 'locked'], 'the twelve hours ended');
  });
});

test('only when her door said "not unlocked": out of reach, or anything unclear, asks nothing', async () => {
  for (const over of [{ status: () => { throw new TypeError('Failed to fetch'); } }, { status: () => refuse('away', 503) }, { status: () => refuse('locked', 423) }, { unlocked: true, history: () => refuse('locked', 423) }]) {
    await withDom(server, {}, async (d) => {
      const { tab, w } = await lockedTab(d, over);
      await tab.open(); await tick();
      assert.equal(w.touches, 0);
      w.status = null; w.history = null; w.unlocked = false;
      await tab.open(); await tick();
      assert.equal(w.touches, 0, 'nor when the line is back');
    });
  }
});

test('not while a question of hers waits: it is on the page first', async () => {
  await withDom(server, {}, async (d) => {
    const approval = { run: 'r', request: 'a', generation: 1, command: 'ls', reason: '', choices: ['once', 'deny'], expires: soon() };
    const { tab, w } = await lockedTab(d, { approval, now: Date.now() });
    await tab.open(); await tick();
    assert.deepEqual([w.touches, tab.snapshot().card?.request], [0, 'a']);
  });
});

test('not out of view, not without the focus, also when he leaves between the question and the window', async () => {
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { still: false });
    await tab.open(); await tick();
    assert.deepEqual([w.touches, w.begins], [0, 0], 'her door is not even asked for a challenge');
  });
  await withDom(server, {}, async (d) => {
    const { tab, w } = await lockedTab(d, { begin() { this.still = false; } });
    await tab.open(); await tick();
    assert.deepEqual([w.touches, tab.snapshot().at, tab.snapshot().unlockWhy, tab.snapshot().unlocking], [0, 'locked', null, false]);
    await tab.unlock();
    assert.equal(w.touches, 1, 'the button works');
  });
});

test('a No counts for an hour, over a reload too; closed, refused, too late', async () => {
  const later = (w) => () => { w.now += 5000; return no(); };
  for (const how of ['closed', 'refused', 'late', 'pressed']) {
    await withDom(server, {}, async (d) => {
      const { tab, w, again } = await lockedTab(d);
      if (how === 'closed') w.touch = later(w);
      if (how === 'refused') w.answer = () => refuse('touch_refused', 403);
      if (how === 'late') w.answer = () => refuse('challenge_over', 409);
      if (how === 'pressed') { w.opening = false; w.touch = no; }
      await tab.open(); await tick();
      if (how === 'pressed') await tab.unlock();
      assert.equal(w.touches, 1, how);
      assert.ok(tab.snapshot().unlockWhy, `${how}: and says why`);
      w.touch = async () => ({ id: 'k' }); w.answer = null;
      await tab.open(); await tick();
      await again({ now: w.now + 3_590_000 });
      assert.equal(w.touches, 1, `${how}: a reload is no way around it`);
      await again({ now: w.now + 20_000 });
      assert.equal(w.touches, 2, `${how}: after an hour the opening asks again`);
    });
  }
});

test('a browser that wants a press first is not his No: no message, no silence', async () => {
  await withDom(server, {}, async (d) => {
    const { tab, w, again } = await lockedTab(d, { touch: no });
    await tab.open(); await tick();
    assert.deepEqual([w.touches, tab.snapshot().at, tab.snapshot().unlockWhy], [1, 'locked', null]);
    await tab.open(); await tick();
    assert.equal(w.touches, 1, 'and nothing asks again on this page');
    w.touch = async () => ({ id: 'k' });
    assert.equal((await again()).snapshot().at, 'open');
  });
});

test('the moment itself: once per load, on her page, ended by another page, the background, no focus and half a minute', async () => {
  const at = async (hash, fn) => withDom(server, { hash }, async (d) => {
    const o = await d.ssr('/src/v2/shell/novie-opening.ts');
    let view = 'visible', focus = true;
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => view });
    d.w.document.hasFocus = () => focus;
    o.forgetOpening();
    const stop = o.watchOpening();
    const realNow = Date.now;
    try { await fn({ o, d, view: (v) => { view = v; d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }, focus: (f) => { focus = f; }, goTo: (h) => { d.w.location.hash = h; d.w.dispatchEvent(new d.w.Event('hashchange')); }, wait: (ms) => { Date.now = () => realNow() + ms; } }); } finally { Date.now = realNow; stop(); o.forgetOpening(); }
  });
  await at('#/agents', ({ o }) => { assert.deepEqual([o.takeOpening(), o.stillOpening(), o.takeOpening()], [true, true, false]); });
  await at('#/agents', ({ o }) => { o.takeOpening(); o.watchOpening()(); assert.equal(o.takeOpening(), false, 'signed out and in again: the same load'); });
  await at('#/chat', ({ o, goTo }) => { goTo('#/agents'); assert.equal(o.takeOpening(), false, 'he came from another tab'); });
  await at('#/agents/tasks', ({ o }) => assert.equal(o.takeOpening(), false));
  await at('#/agents', ({ o, goTo }) => { o.takeOpening(); goTo('#/chat'); goTo('#/agents'); assert.equal(o.stillOpening(), false); });
  await at('#/agents', ({ o, view }) => { o.takeOpening(); view('hidden'); view('visible'); assert.equal(o.stillOpening(), false); });
  await at('#/agents', ({ o, focus }) => { o.takeOpening(); focus(false); assert.equal(o.stillOpening(), false); });
  await at('#/agents', ({ o, wait }) => { o.takeOpening(); wait(31_000); assert.equal(o.stillOpening(), false); });
});
