'use strict';
// The Agents tab as a chat with Novie (src/v2/data/novie-tab.ts, surfaces/NovieChat.tsx): his words are never lost and never said twice, nothing of them is
// written down, "Allow once" needs the end of the command and its own touch, and without the server's switch nothing of it shows. A made-up server; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const WORD = 'MARKERword';
const soon = () => new Date(Date.now() + 300000).toISOString();
const card = (more = {}) => ({ run: 'r_1', request: 'a_1', generation: 7, command: `rm -rf /tmp/${WORD}`, reason: 'deletes a folder', choices: ['once', 'deny'], expires: soon(), ...more });
const refuse = (code, status = 409, more = {}) => new Response(JSON.stringify({ event: 'error', code, retry_after: null, ...more }), { status });
const frames = (...events) => events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');

/** The server as the page sees it. `she` is changed by a test; `asked` is everything that was asked. */
function madeUp() {
  const she = { unlocked: true, novie: 'awake', runs: [], approval: null, messages: [], older: null, send: null, answer: {}, down: false };
  const asked = [], touches = [], waits = [];
  let line = null;
  const deps = {
    fetch: async (url, init = {}) => {
      const p = url.replace('/api/novie-tab', ''), body = init.body ? JSON.parse(init.body) : undefined;
      asked.push({ p, body });
      if (she.down) throw new TypeError('Failed to fetch');
      const special = she.answer[`${p}${body?.step ? ` ${body.step}` : ''}`];
      if (special) return special();
      const ok = (v) => new Response(JSON.stringify(v), { status: 200 });
      if (p === '/status') return ok(she.unlocked ? { unlocked: true, until: soon(), novie: she.novie, wakes: null, runs: she.runs, approval: she.approval } : { unlocked: false });
      if (p.startsWith('/history')) return she.unlocked ? ok({ messages: she.messages, older: she.older }) : refuse('locked', 423);
      if (p === '/unlock') { if (body.step === 'begin') return ok({ challenge_id: 'c_1', options: { for: 'unlock' } }); she.unlocked = true; return ok({ until: soon() }); }
      if (p === '/approval') return ok(body.step === 'begin' ? { challenge_id: 'c_2', options: { for: 'once' } } : { choice: body.choice });
      if (p === '/stop') return ok({ stopping: true });
      if (p === '/send') {
        if (she.send) return she.send(body);
        const stream = new ReadableStream({ start(c) { line = c; } });
        init.signal?.addEventListener('abort', () => { try { line.error(new Error('gone')); } catch { /* closed */ } });
        return new Response(stream, { status: 200 });
      }
      return refuse('not_found');
    },
    touch: async (options) => { touches.push(options); return { id: 'k' }; },
    uuid: (() => { let n = 0; return () => `id-${n += 1}`; })(),
    now: () => Date.now(),
    later: (fn, ms) => { const w = { fn, ms, off: false }; waits.push(w); return () => { w.off = true; }; },
    visible: () => true,
    opening: { take: () => false, still: () => false },
  };
  const say = (...events) => line.enqueue(new TextEncoder().encode(frames(...events)));
  return { she, asked, touches, deps, say, cut: () => line.close(), next: async (ms) => { const w = waits.filter((x) => !x.off && x.ms === ms).pop(); assert.ok(w, `nothing waits ${ms} ms`); w.off = true; await w.fn(); await tick(); } };
}
const tick = async (n = 8) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };
const load = async (d) => (await d.ssr('/src/v2/data/novie-tab.ts')).NovieTab;
const him = (tab) => tab.snapshot().lines.filter((l) => l.kind === 'said' && l.who === 'him').map((l) => l.text);
const sent = (m) => m.asked.filter((a) => a.p === '/send').map((a) => a.body);

test('an answer as it comes: pieces, what she uses, and the whole of it in the end', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), tab = new (await load(d))('u1', m.deps);
    await tab.open();
    assert.equal(tab.snapshot().at, 'open');
    tab.type(' Hello ');
    const done = tab.send();
    await tick();
    assert.deepEqual(sent(m), [{ message_id: 'id-1', text: 'Hello' }]);
    assert.deepEqual([tab.snapshot().draft, him(tab)], ['', ['Hello']]);
    assert.equal(tab.snapshot().live.run, null, 'no Stop before she has it');
    m.say({ event: 'accepted', run: 'r_1' }, { event: 'tool', name: 'memory', state: 'started' }, { event: 'mood', colour: 'green' });
    await tick();
    assert.deepEqual([tab.snapshot().live.run, tab.snapshot().live.tool], ['r_1', 'memory']);
    m.say({ event: 'text', add: 'Ber' }, { event: 'text', add: 'tha' });
    await tick();
    assert.equal(tab.snapshot().live.text, 'Bertha');
    tab.type('next');
    await tab.send();
    assert.equal(sent(m).length, 1, 'one at a time');
    m.say({ event: 'reply', run: 'r_1', result: 'completed', text: 'Bertha, of course.', cut: false, pictures: 0 }, { event: 'end' });
    m.cut();
    await done;
    assert.deepEqual([tab.snapshot().live, tab.snapshot().lines.at(-1).text, tab.snapshot().draft, tab.snapshot().note], [null, 'Bertha, of course.', 'next', null]);
  });
});

test('a frame that comes in two pieces is one event', async () => {
  const { framesOf } = await server.ssrLoadModule('/src/v2/data/novie-tab.ts');
  const buffer = { text: 'data: {"event":"te' };
  assert.deepEqual([...framesOf(buffer)], []);
  buffer.text += 'xt"}\n\n: note\n\ndata: {"event":"end"}\n\nda';
  assert.deepEqual([...framesOf(buffer)].map((e) => e.event), ['text', 'end']);
  assert.equal(buffer.text, 'da');
});

test('his words come back into the box when she does not have them, and are not said twice', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    // Refused before she had it: back in the box, before what he typed since, and the same words keep their id.
    for (const code of ['away', 'too_many', 'too_large', 'door_failed', 'locked']) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps);
      await tab.open();
      m.she.send = () => { tab.type('and more'); return refuse(code, 503); };
      tab.type('Hello');
      await tab.send();
      assert.equal(tab.snapshot().draft, 'Hello\n\nand more', code);
      assert.deepEqual(him(tab), [], code);
      if (code === 'locked') { assert.equal(tab.snapshot().at, 'locked'); continue; }
      assert.deepEqual([tab.snapshot().note.code, tab.snapshot().note.cameBack], [code, true]);
      m.she.send = () => refuse('away', 503);
      tab.type('Hello'); await tab.send();
      tab.type('Hello, changed'); await tab.send();
      assert.deepEqual(sent(m).map((b) => b.message_id), ['id-1', 'id-1', 'id-2'], code);
    }
    // The line broke and nobody knows: she is asked.
    const lost = async (she, before) => {
      const m = madeUp(), tab = new NovieTab('u1', m.deps);
      if (before) m.she.messages = before;
      await tab.open();
      m.she.send = () => { Object.assign(m.she, she); throw new TypeError('Load failed'); };
      tab.type('Hello'); await tab.send(); await tick();
      return { m, tab };
    };
    const hello = (id) => ({ message: id, at: soon(), who: 'him', text: 'Hello', cut: false, pictures: 0 });
    let r = await lost({ messages: [hello('m_1'), { ...hello('m_2'), who: 'novie', text: 'Hi.' }] });
    assert.deepEqual([r.tab.snapshot().draft, r.tab.snapshot().lines.length, r.tab.snapshot().note], ['', 2, null], 'she has it');
    r = await lost({});
    assert.deepEqual([r.tab.snapshot().draft, r.tab.snapshot().note.code], ['Hello', 'lost'], 'she does not');
    r = await lost({}, [hello('m_1')]);
    assert.equal(r.tab.snapshot().draft, 'Hello', 'the same words from yesterday are not this message');
    r = await lost({ runs: ['r_9'] });
    assert.deepEqual([r.tab.snapshot().draft, r.tab.snapshot().live.run], ['', 'r_9'], 'she is at it');
    r = await lost({ down: true });
    assert.deepEqual([r.tab.snapshot().draft, r.tab.snapshot().note.cameBack], ['Hello', true]);
    // Back on line: the same id, and "already sent" finds the answer instead of asking her again.
    r.m.she.down = false;
    r.m.she.messages = [hello('m_1')];
    r.m.she.send = () => refuse('already_sent', 409, { run: 'r_1' });
    await r.tab.send(); await tick();
    assert.deepEqual(sent(r.m).map((b) => b.message_id), ['id-1', 'id-1']);
    assert.deepEqual([r.tab.snapshot().draft, him(r.tab)], ['', ['Hello']]);
  });
});

test('the phone was gone in mid-answer: the page finds the answer again', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), tab = new (await load(d))('u1', m.deps);
    Object.assign(m.she, { novie: 'answering', runs: ['r_1'], approval: card(), messages: [{ message: 'm_1', at: soon(), who: 'him', text: 'Hello', cut: false, pictures: 0 }] });
    await tab.open();
    assert.deepEqual([tab.snapshot().live.run, tab.snapshot().live.attached, tab.snapshot().card.request], ['r_1', false, 'a_1']);
    await tab.deny();
    assert.equal(tab.snapshot().card, null);
    await m.next(2000);
    assert.equal(tab.snapshot().card, null, 'an answered question does not come back');
    m.she.runs = []; m.she.approval = null; m.she.novie = 'awake';
    m.she.messages = [...m.she.messages, { message: 'm_2', at: soon(), who: 'novie', text: 'Hi.', cut: false, pictures: 0 }];
    await m.next(2000);
    assert.deepEqual([tab.snapshot().live, tab.snapshot().lines.map((l) => l.text)], [null, ['Hello', 'Hi.']]);

    // A line that says nothing for a minute is a broken one.
    tab.type('Again');
    const done = tab.send();
    await tick();
    m.say({ event: 'accepted', run: 'r_2' });
    await tick();
    m.she.messages = [...m.she.messages, { message: 'm_3', at: soon(), who: 'him', text: 'Again', cut: false, pictures: 0 }, { message: 'm_4', at: soon(), who: 'novie', text: 'Here.', cut: false, pictures: 0 }];
    await m.next(60000);
    await done;
    assert.deepEqual([tab.snapshot().live, tab.snapshot().lines.at(-1).text, tab.snapshot().draft], [null, 'Here.', '']);
  });
});

test('"Allow once" takes a touch of its own; "Deny" takes none; a refusal allows nothing', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const open = async (more) => { const m = madeUp(), tab = new NovieTab('u1', m.deps); Object.assign(m.she, { runs: ['r_1'], approval: card(more) }); await tab.open(); m.asked.length = 0; return { m, tab }; };
    const which = { run: 'r_1', request: 'a_1', generation: 7 };
    let { m, tab } = await open();
    await tab.allow();
    assert.deepEqual(m.asked.map((a) => a.body), [{ step: 'begin', ...which, choice: 'once' }, { step: 'answer', ...which, choice: 'once', challenge_id: 'c_2', credential: { id: 'k' } }]);
    assert.deepEqual(m.touches, [{ for: 'once' }]);
    assert.equal(tab.snapshot().lines.at(-1).outcome, 'once');

    ({ m, tab } = await open());
    await tab.deny();
    assert.deepEqual([m.asked.map((a) => a.body), m.touches], [[{ step: 'answer', ...which, choice: 'deny' }], []]);
    assert.equal(tab.snapshot().lines.at(-1).outcome, 'deny');

    // The passkey window was closed: the question is still there, and no answer went out.
    ({ m, tab } = await open());
    m.deps.touch = async () => { throw Object.assign(new Error('no'), { name: 'NotAllowedError' }); };
    await tab.allow();
    assert.deepEqual([m.asked.length, tab.snapshot().card.request, tab.snapshot().cardWhy, tab.snapshot().cardBusy], [1, 'a_1', 'cancelled', false]);
    for (const [code, status] of [['touch_refused', 403], ['challenge_over', 409], ['too_many', 429]]) {
      ({ m, tab } = await open());
      m.she.answer['/approval answer'] = () => refuse(code, status);
      await tab.allow();
      assert.deepEqual([tab.snapshot().card.request, tab.snapshot().cardWhy], ['a_1', code]);
      assert.ok(!tab.snapshot().lines.some((l) => l.kind === 'answered'));
    }
    ({ m, tab } = await open());
    m.she.answer['/approval answer'] = () => refuse('approval_over');
    await tab.deny();
    assert.deepEqual([tab.snapshot().card, tab.snapshot().note.code], [null, 'approval_over']);
    // The twelve hours ran out: locked, but the question stays, because "Deny" works without a touch.
    ({ m, tab } = await open());
    m.she.answer['/approval begin'] = () => refuse('locked', 423);
    await tab.allow();
    assert.deepEqual([tab.snapshot().at, tab.snapshot().card.request], ['locked', 'a_1']);
    // What can't be shown can't be allowed.
    ({ m, tab } = await open({ command: '', choices: ['deny'] }));
    await tab.allow();
    assert.deepEqual([m.asked.length, tab.snapshot().card.request], [0, 'a_1']);
  });
});

/** The page with a tab of its own, and an IntersectionObserver the test speaks for. */
async function page(d, m) {
  const seen = [];
  d.w.IntersectionObserver = global.IntersectionObserver = class { constructor(fn, o) { this.fn = fn; this.options = o; } observe(el) { this.el = el; seen.push(this); } unobserve() {} disconnect() {} };
  const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts');
  const { NovieChat } = await d.ssr('/src/v2/surfaces/NovieChat.tsx');
  const tab = new NovieTab('u1', m.deps);
  await d.mount(d.React.createElement(NovieChat, { tab }));
  await d.waitFor(() => d.q('[data-novie-tab]')?.dataset.novieTab !== 'checking', { what: 'an answer' });
  const ends = () => seen.filter((o) => o.el?.hasAttribute('data-novie-end'));
  return { tab, ends };
}

test('the card: the whole command as plain text, and "Allow once" only after its end was in view', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const command = `echo ok${'\n'.repeat(120)}rm -rf /tmp/<b>x</b> \u202egnp.exe`;
    Object.assign(m.she, { runs: ['r_1'], approval: card({ command, reason: '**bold** <img src=x>' }) });
    const { ends } = await page(d, m);
    const ask = d.q('[data-novie-ask]');
    assert.equal(ask.querySelector('pre').textContent, command.replace('\u202e', '<U+202E>'), 'all of it, the empty lines too, hidden signs spelled out');
    assert.equal(ask.querySelectorAll('pre *, img, strong, b').length, 0, 'nothing in it is read as a page');
    const allow = d.q('[data-novie-allow]');
    assert.equal(allow.disabled, true);
    assert.equal(d.q('[data-novie-deny]').disabled, false, '"Deny" is there from the start');
    assert.match(d.q('[data-novie-more]').textContent, /It goes on below: 121 lines in all/);
    await d.click(allow);
    assert.ok(!m.asked.some((a) => a.p === '/approval'), 'nothing was asked');
    const [end] = ends();
    // The mark sits after the last word, and what the buttons cover doesn't count as seen.
    assert.ok(ask.querySelector('pre').compareDocumentPosition(end.el) & 4);
    assert.match(end.options.rootMargin, /^0px 0px -\d+px 0px$/);
    assert.equal(end.options.root, d.q('.nt-scroll'));
    await d.act(async () => end.fn([{ isIntersecting: false }]));
    assert.equal(d.q('[data-novie-allow]').disabled, true);
    await d.act(async () => end.fn([{ isIntersecting: true }]));
    assert.equal(d.q('[data-novie-allow]').disabled, false);
    assert.equal(d.q('[data-novie-more]'), null);
    assert.match(d.q('[role=timer]').textContent, /Ends in [45]:\d\d\. Then nothing runs\./);
    // The next question starts unread.
    m.she.approval = card({ request: 'a_2', command: 'ls' });
    await d.click(d.q('[data-novie-deny]'));
    await d.act(async () => { await m.next(2000); });
    await d.waitFor(() => d.q('[data-novie-ask="a_2"]'), { what: 'the next question' });
    assert.equal(d.q('[data-novie-allow]').disabled, true);
    // Also when it takes the place of one that was read and then answered in another browser.
    await d.act(async () => ends().at(-1).fn([{ isIntersecting: true }]));
    assert.equal(d.q('[data-novie-allow]').disabled, false);
    m.she.approval = card({ request: 'a_3', command: 'rm -rf /' });
    await d.act(async () => { await m.next(2000); });
    assert.equal(d.q('[data-novie-ask]').dataset.novieAsk, 'a_3');
    assert.equal(d.q('[data-novie-allow]').disabled, true, 'nobody has read this one');
  });
});

test('after the five minutes neither button works, and a question that can only be denied has no "Allow"', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { runs: ['r_1'], approval: card({ expires: new Date(Date.now() + 900).toISOString() }) });
    const { ends } = await page(d, m);
    await d.act(async () => ends()[0].fn([{ isIntersecting: true }]));
    await d.waitFor(() => /The time is over/.test(d.q('[role=timer]').textContent), { what: 'the end of the time' });
    assert.deepEqual([d.q('[data-novie-allow]').disabled, d.q('[data-novie-deny]').disabled], [true, true]);
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { runs: ['r_1'], approval: card({ command: '', choices: ['deny'] }) });
    await page(d, m);
    assert.equal(d.q('[data-novie-allow]'), null);
    assert.match(d.q('[data-novie-ask]').textContent, /can’t be allowed here/);
  });
});

test('her words go through the safe renderer: no script, no picture from elsewhere, no address that runs', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const text = '<img src=x onerror="window.__bad=1"><script>window.__bad=1</script>\n\n![a](https://elsewhere.invalid/p.png?q=secret) [b](javascript:window.__bad=1)\n\n**Bold**';
    m.she.messages = [{ message: 'm_1', at: soon(), who: 'him', text: '**mine** <b>x</b>', cut: false, pictures: 0 }, { message: 'm_2', at: soon(), who: 'novie', text, cut: true, pictures: 2 }];
    await page(d, m);
    const hers = d.q('[data-novie-said]');
    assert.equal(hers.querySelectorAll('script, img, [onerror], a[href^="javascript"]').length, 0, hers.innerHTML);
    assert.equal(hers.querySelector('strong').textContent, 'Bold');
    assert.equal(d.q('[data-novie-him]').textContent, '**mine** <b>x</b>');
    assert.match(d.text(), /longer than shown here\. 2 pictures aren’t shown/);
  });
});

test('locked: one button, the sentence about the finger until he has unlocked once, his draft kept', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.unlocked = false;
    const { tab } = await page(d, m);
    assert.equal(d.qa('[data-novie-tab] button').length, 1);
    assert.equal(d.q('[data-novie-unlock]').textContent.trim(), 'Unlock with your passkey');
    assert.equal(d.q('[data-novie-first]').textContent, 'Noevia asks for your finger or face once when you open it, to unlock Novie. If it asks any other time and you didn’t just press something, press Deny.');
    assert.equal(d.q('[data-novie-box]'), null);
    m.deps.touch = async () => { throw Object.assign(new Error('no'), { name: 'NotAllowedError' }); };
    await d.click(d.q('[data-novie-unlock]'));
    await d.waitFor(() => /Still locked/.test(d.q('.nt-why').textContent), { what: 'the reason' });
    assert.equal(tab.heard(), false);
    m.deps.touch = async () => ({ id: 'k' });
    await d.act(async () => tab.type('half a thought'));
    assert.match(d.text(), /Your message is still in the box\./);
    await d.click(d.q('[data-novie-unlock]'));
    await d.waitFor(() => d.q('[data-novie-box]'), { what: 'the chat' });
    assert.equal(d.q('[data-novie-box]').value, 'half a thought');
    assert.match(d.q('[data-novie-hello]').textContent, /Hello, Someone\.I’m Novie\./);
    assert.equal(tab.heard(), true);
  });
});

test('nothing said here is written down in the browser', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    const logged = [];
    const saved = {};
    for (const k of ['log', 'info', 'warn', 'error', 'debug']) { saved[k] = console[k]; console[k] = (...a) => logged.push(a.join(' ')); }
    try {
      await d.setValue(d.q('[data-novie-box]'), `My ${WORD}`);
      await d.act(async () => { void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }, { event: 'approval', ...card() }, { event: 'text', add: WORD }); await tick(); });
      assert.ok(d.text().includes(WORD));
      await d.act(async () => { m.say({ event: 'error', code: 'door_failed' }); m.cut(); await tick(20); });
    } finally { Object.assign(console, saved); }
    const stored = [d.w.localStorage, d.w.sessionStorage].flatMap((s) => Array.from({ length: s.length }, (_, i) => `${s.key(i)}=${s.getItem(s.key(i))}`));
    assert.ok(![...stored, ...logged, d.w.document.title, d.w.location.href, d.w.document.cookie].some((x) => x.includes(WORD)), JSON.stringify(stored));
  });
});

/** The whole way through the account: the real session, sign-in and sign-out, and her page inside them. The account's server answers; hers can be made to. */
async function account(d, she) {
  const { SessionGate, useSession } = await d.ssr('/src/v2/data/session.tsx');
  const { NovieChat } = await d.ssr('/src/v2/surfaces/NovieChat.tsx');
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const at = {};
  function Inside() { at.session = useSession(); return d.React.createElement(NovieChat); }
  await d.mount(d.React.createElement(SessionGate, { signIn: (p) => { at.signIn = p; return d.React.createElement('p', { 'data-out': '' }, 'Signed out'); } }, d.React.createElement(Inside)));
  await d.waitFor(() => d.q(`[data-novie-tab="${she.first ?? 'open'}"]`), { what: 'her page' });
  return at;
}
const me = { id: 'u1', username: 'someone', displayName: 'Someone', role: 'admin', disabled: false, diaryEnabled: false, onboarded: true };
const accountServer = (she) => (p, method, body) => {
  if (p === '/api/auth/session') return { user: me };
  if (p === '/api/auth/logout') return { ok: true };
  if (p === '/api/auth/login/password') return { user: me };
  if (p.startsWith('/api/novie-tab')) return she.answer(p.slice('/api/novie-tab'.length), body);
  return undefined;
};

test('signing out forgets the chat: after signing in with the password only, and her door out of reach, no old line is on the page', async () => {
  let fail;
  const out = new Promise((_, no) => { fail = () => no(new TypeError('Failed to fetch')); });
  const she = { down: false, answer(p) {
    if (she.down) return out;
    if (p === '/status') return { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null };
    return { messages: [{ message: 'm_1', at: soon(), who: 'him', text: `My ${WORD}`, cut: false, pictures: 0 }, { message: 'm_2', at: soon(), who: 'novie', text: `Your ${WORD}`, cut: false, pictures: 0 }], older: null };
  } };
  await withDom(server, { hash: '#/agents', handler: accountServer(she) }, async (d) => {
    const at = await account(d, she);
    assert.equal(d.text().split(WORD).length, 3, 'two lines are there');
    await d.setValue(d.q('[data-novie-box]'), `draft ${WORD}`);
    await d.act(async () => { await at.session.signOut(); });
    await d.waitFor(() => d.q('[data-out]'), { what: 'the sign-in page' });
    she.down = true;
    await d.act(async () => { await at.signIn.onSubmit('someone', 'made-up-password'); });
    await d.waitFor(() => d.q('[data-novie-tab]'), { what: 'her page again' });
    assert.equal(d.q('[data-novie-tab]').dataset.novieTab, 'checking', 'nothing is known yet');
    assert.ok(!d.q('#root').innerHTML.includes(WORD), 'not even before her door has answered');
    await d.act(async () => { fail(); });
    await d.waitFor(() => d.q('[data-novie-tab="unreachable"]'), { what: 'the answer that failed' });
    assert.ok(!d.q('#root').innerHTML.includes(WORD), 'and not when it does not answer');
  });
});

test('an answer that runs is no longer read once he is signed out, however that comes about', async () => {
  const ways = {
    'a sign-out': (d, at) => at.session.signOut(),
    'a session that is gone': (d) => d.w.dispatchEvent(new d.w.Event('noevia:unauthorized')),
    'another account in this browser': async (d) => d.w.dispatchEvent(new d.w.Event((await d.ssr('/src/shared/account-session.ts')).ACCOUNT_CHANGED_EVENT)),
  };
  for (const [how, leave] of Object.entries(ways)) {
    let line, stopped = false;
    const she = { answer(p) {
      if (p === '/status') return { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null };
      if (p.startsWith('/history')) return { messages: [], older: null };
      return new Response(new ReadableStream({ start(c) { line = c; }, cancel() { stopped = true; } }), { status: 200 });
    } };
    await withDom(server, { hash: '#/agents', handler: accountServer(she) }, async (d) => {
      const at = await account(d, she);
      const { novieTabOf } = await d.ssr('/src/v2/data/novie-tab.ts');
      const tab = novieTabOf('u1');
      await d.setValue(d.q('[data-novie-box]'), 'Hello');
      await d.click(d.q('[data-novie-send]'));
      await d.waitFor(() => line, { what: 'the line' });
      const say = (...e) => line.enqueue(new TextEncoder().encode(frames(...e)));
      await d.act(async () => { say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: WORD }); await tick(); });
      assert.equal(tab.snapshot().live.text, WORD);
      await d.act(async () => { await leave(d, at); await tick(); });
      assert.equal(stopped, true, `${how}: it is still being read`);
      assert.ok(!JSON.stringify(tab.snapshot()).includes(WORD), `${how}: her words are still in memory`);
      assert.notEqual(novieTabOf('u1'), tab, `${how}: the old chat comes back`);
      (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams(); // the next way starts afresh
    });
  }
});

test('the names: Novie only when the server says so for this account, never from what the browser remembers', async () => {
  for (const [flags, want] of [[{ agents: true }, 'Agents'], [{ agents: true, novieTab: true }, 'Novie']]) {
    let say;
    const said = new Promise((r) => { say = r; });
    await withDom(server, { handler: (p) => (p === '/api/features' ? said.then(() => ({ flags })) : undefined) }, async (d) => {
      d.w.localStorage.setItem('noevia:feature-flags', JSON.stringify({ novieTab: true }));
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { SlimMenu } = await d.ssr('/src/v2/shell/SlimMenu.tsx');
      await d.mount(d.React.createElement(SlimMenu, { modes: ['agent', 'classic'], pending: false, current: 'agent', onPage: true, needsYou: 0, onPick() {} }));
      assert.match(d.q('.slim-item').textContent, /^Agents/, 'not before the server has said so');
      say();
      await d.settle();
      assert.match(d.q('.slim-item').textContent, new RegExp(`^${want}`));
    });
  }
});

test('the shell shows her page only behind the switch, and asks her routes nothing without it', () => {
  const src = (p) => fs.readFileSync(path.join(__dirname, '..', '..', 'src', 'v2', p), 'utf8');
  const shell = src('shell/AppShell.tsx');
  assert.match(shell, /const novie = useNovieHome\(\);\n\s*const plain = useSubroute\(\) === '';\n\s*if \(novie\.on && plain\) return <NovieChat \/>;/);
  assert.equal(shell.match(/<NovieChat/g).length, 1);
  assert.match(shell, /const NovieChat = lazyNamed\(/, 'its code is not even fetched');
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const root = path.join(__dirname, '..', '..', 'src');
  const users = walk(root).filter((f) => /\.tsx?$/.test(f) && /api\/novie-tab|data\/novie-tab/.test(fs.readFileSync(f, 'utf8'))).map((f) => path.relative(root, f)).sort();
  assert.deepEqual(users, ['v2/data/novie-tab.ts', 'v2/surfaces/NovieChat.tsx']);
});
