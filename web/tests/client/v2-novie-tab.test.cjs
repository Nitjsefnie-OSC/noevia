'use strict';
// The Agents tab as a chat with Novie (src/v2/data/novie-tab.ts, surfaces/NovieChat.tsx): his words are never lost and never said twice, nothing of them is
// written down, "Allow once" needs the end of the command and its own touch, and without the server's switch nothing of it shows. A made-up server; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { inspect } = require('node:util');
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
  // Every message has a line of its own; `say` speaks on the newest one, `on(n)` on the nth.
  const lines = [];
  const she = { unlocked: true, novie: 'awake', wakes: null, runs: [], waiting: null, steer: undefined, added: undefined, approval: null, messages: [], older: null, send: null, answer: {}, down: false };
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
      if (p === '/status') return ok(she.unlocked ? { unlocked: true, until: soon(), novie: she.novie, wakes: she.wakes, runs: she.runs, waiting: she.waiting, steer: she.steer, added: she.added, approval: she.approval } : { unlocked: false });
      if (p.startsWith('/history')) return she.unlocked ? ok({ messages: she.messages, older: she.older }) : refuse('locked', 423);
      if (p === '/unlock') { if (body.step === 'begin') return ok({ challenge_id: 'c_1', options: { for: 'unlock' } }); she.unlocked = true; return ok({ until: soon() }); }
      if (p === '/approval') return ok(body.step === 'begin' ? { challenge_id: 'c_2', options: { for: 'once' } } : { choice: body.choice });
      if (p === '/stop') return ok({ stopping: true });
      if (p === '/send') {
        if (she.send) return she.send(body);
        const stream = new ReadableStream({ start(c) { line = c; } }), mine = line;
        lines.push(mine);
        init.signal?.addEventListener('abort', () => { try { mine.error(new Error('gone')); } catch { /* closed */ } });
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
  const speak = (l, events) => l.enqueue(new TextEncoder().encode(frames(...events)));
  const say = (...events) => speak(line, events);
  const on = (n) => ({ say: (...events) => speak(lines[n - 1], events), cut: () => lines[n - 1].close() });
  const waiting = () => waits.filter((w) => !w.off).map((w) => w.ms);
  return { she, asked, touches, deps, waits, waiting, say, on, cut: () => line.close(), next: async (ms) => { const w = waits.filter((x) => !x.off && x.ms === ms).pop(); assert.ok(w, `nothing waits ${ms} ms`); w.off = true; await w.fn(); await tick(); } };
}
const tick = async (n = 8) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };
const line = (id, who, text) => ({ message: id, at: soon(), who, text, cut: false, pictures: 0 });
/** An answer that comes only when the test says so. */
const held = (make) => { let go; const until = new Promise((r) => { go = r; }); return { go, answer: async () => { await until; return make(); } }; };
const status = (more = {}) => new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, ...more }), { status: 200 });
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

test('back on the page he writes at once: no older answer takes his message, her words or Stop away', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    let m = madeUp(), tab = new NovieTab('u1', m.deps);
    await tab.open();
    const slow = held(status);
    m.she.answer['/status'] = slow.answer;
    const back = tab.open();
    await tick();
    tab.type('Hello');
    const done = tab.send();
    await tick();
    m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'One ' });
    await tick();
    slow.go(); await back; await tick();
    m.say({ event: 'text', add: 'two' });
    await tick();
    assert.deepEqual([him(tab), tab.snapshot().live?.run, tab.snapshot().live?.text], [['Hello'], 'r_1', 'One two']);
    // What that asking would have shown is made up for once she has answered.
    delete m.she.answer['/status'];
    m.she.messages = [line('m_0', 'novie', 'Said elsewhere.'), line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'One two.')];
    m.say({ event: 'reply', run: 'r_1', result: 'completed', text: 'One two.', cut: false, pictures: 0 }, { event: 'end' });
    m.cut(); await done;
    await m.next(2000);
    assert.deepEqual(tab.snapshot().lines.map((l) => l.text), ['Said elsewhere.', 'Hello', 'One two.']);

    // A look away before her first word: a line that has only just begun is not a quiet one, however long ago the last one was.
    m = madeUp(); tab = new NovieTab('u1', m.deps);
    await tab.open();
    tab.type('Hello'); void tab.send(); await tick();
    await tab.open(); await tick(20);
    assert.deepEqual([tab.snapshot().draft, tab.snapshot().note, !!tab.snapshot().live, m.waiting()], ['', null, true, [60000]]);
  });
});

/** Her whole answer to the message whose line is `l`. */
const whole = async (l, run, text, more = {}) => { l.say({ event: 'text', add: text }, { event: 'reply', run, result: 'completed', code: null, text, cut: false, pictures: 0, ...more }, { event: 'end' }); l.cut(); await tick(); };
const waits = (tab) => tab.snapshot().waiting.map((w) => [w.text, w.run].join(' '));
/** She answers "One"; "Two" and "Three" wait. */
async function three(NovieTab, m = madeUp()) {
  const tab = new NovieTab('u1', m.deps);
  await tab.open();
  for (const [i, text] of ['One', 'Two', 'Three'].entries()) { tab.type(text); void tab.send(); await tick(); m.on(i + 1).say({ event: 'accepted', run: `r_${i + 1}` }); await tick(); }
  return { m, tab };
}

test('he writes while she answers: it leaves at once, waits in its order, and each gets its own answer', async () => {
  await withDom(server, {}, async (d) => {
    const { m, tab } = await three(await load(d));
    assert.deepEqual([sent(m).map((b) => b.text), him(tab), waits(tab), tab.snapshot().live.run], [['One', 'Two', 'Three'], ['One'], ['Two r_2', 'Three r_3'], 'r_1']);
    // What comes on the second line before its turn doesn't get between her words.
    m.on(1).say({ event: 'text', add: 'First ' });
    m.on(2).say({ event: 'asleep', until: new Date(Date.now() - 1000).toISOString() }, { event: 'text', add: 'Sec' });
    await tick();
    assert.deepEqual([tab.snapshot().live.text, waits(tab)], ['First ', ['Two r_2', 'Three r_3']]);
    await whole(m.on(1), 'r_1', 'First answer.');
    assert.deepEqual([texts(tab), tab.snapshot().live.run, tab.snapshot().live.text, tab.snapshot().live.asleepUntil, waits(tab)], [['him One', 'novie First answer.', 'him Two'], 'r_2', 'Sec', null, ['Three r_3']]);
    await whole(m.on(2), 'r_2', 'Second answer.');
    await whole(m.on(3), 'r_3', 'Third answer.');
    assert.deepEqual([texts(tab), tab.snapshot().live, waits(tab), m.waiting()], [['him One', 'novie First answer.', 'him Two', 'novie Second answer.', 'him Three', 'novie Third answer.'], null, [], []]);
  });
});

test('they leave one after the other, and what would have followed comes back with the one that was refused', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), m = madeUp(), tab = new NovieTab('u1', m.deps);
    await tab.open();
    tab.type('One'); void tab.send(); await tick();
    tab.type('Two'); void tab.send(); tab.type('Three'); void tab.send(); await tick();
    assert.deepEqual([sent(m).map((b) => b.text), waits(tab)], [['One'], ['Two ', 'Three ']], 'not before she has the first');
    m.she.send = () => refuse('too_large', 413);
    tab.type('and more');
    m.on(1).say({ event: 'accepted', run: 'r_1' }); await tick(20);
    assert.deepEqual([sent(m).map((b) => b.text), waits(tab), tab.snapshot().draft, tab.snapshot().note.code, tab.snapshot().live.run], [['One', 'Two'], [], 'Two\n\nThree\n\nand more', 'too_large', 'r_1']);
    // Five are with her: the sixth doesn't leave.
    m.she.send = null;
    tab.type('');
    for (let i = 2; i <= 5; i += 1) { tab.type(`N${i}`); void tab.send(); await tick(); m.say({ event: 'accepted', run: `r_${i}` }); await tick(); }
    const before = sent(m).length;
    tab.type('N6'); await tab.send();
    assert.deepEqual([sent(m).length, tab.snapshot().draft, tab.snapshot().note.code, waits(tab).length], [before, 'N6', 'full', 4]);
  });
});

test('taken back: she never reads it, his words are in the box, and sent again they are a new message', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    let { m, tab } = await three(NovieTab);
    const second = tab.snapshot().waiting[0].id;
    void tab.takeBack(second); await tick();
    assert.equal(tab.snapshot().waiting[0].taking, true);
    assert.deepEqual(m.asked.at(-1), { p: '/stop', body: { run: 'r_2' } });
    m.she.messages = [line('m_1', 'him', 'One')];
    m.on(2).say({ event: 'reply', run: 'r_2', result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(2).cut();
    await tick(20);
    assert.deepEqual([waits(tab), tab.snapshot().draft, him(tab), tab.snapshot().live.run], [['Three r_3'], 'Two', ['One'], 'r_1']);
    void tab.send(); await tick();
    assert.equal(new Set(sent(m).map((b) => b.message_id)).size, 4, 'her door would call the old number already sent');
    await whole(m.on(1), 'r_1', 'First.');
    assert.equal(tab.snapshot().live.run, 'r_3');

    // She had begun on it in that very moment: then it stays, and doesn't come back into the box.
    ({ m, tab } = await three(NovieTab));
    void tab.takeBack(tab.snapshot().waiting[0].id); await tick();
    await whole(m.on(1), 'r_1', 'First.');
    m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'novie', 'First.'), line('m_3', 'him', 'Two')];
    m.she.runs = ['r_3'];
    m.on(2).say({ event: 'reply', run: 'r_2', result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(2).cut();
    await tick(30);
    assert.deepEqual([tab.snapshot().draft, him(tab).slice(0, 2), waits(tab), tab.snapshot().live.run], ['', ['One', 'Two'], [], 'r_3']);

    // Not to be stopped just now: it waits on, and the page says why.
    ({ m, tab } = await three(NovieTab));
    m.she.answer['/stop'] = () => refuse('away', 503);
    await tab.takeBack(tab.snapshot().waiting[1].id);
    assert.deepEqual([waits(tab), tab.snapshot().waiting[1].taking, tab.snapshot().note.code, tab.snapshot().draft], [['Two r_2', 'Three r_3'], false, 'away', '']);

    // Refused at first, then she had it, and he takes it back: the number is used up all the same.
    ({ m, tab } = await three(NovieTab));
    m.she.send = () => refuse('too_many', 429);
    tab.type('Four'); await tab.send();
    m.she.send = null;
    void tab.send(); await tick();
    m.on(4).say({ event: 'accepted', run: 'r_4' }); await tick();
    const fours = () => sent(m).filter((b) => b.text === 'Four').map((b) => b.message_id);
    assert.equal(new Set(fours()).size, 1, 'the same words again after a refusal keep their number');
    void tab.takeBack(fours()[0]); await tick();
    m.on(4).say({ event: 'reply', run: 'r_4', result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(4).cut(); await tick(20);
    assert.equal(tab.snapshot().draft, 'Four');
    void tab.send(); await tick();
    assert.equal(new Set(fours()).size, 2);
  });
});

test('the network goes while messages wait: each is found again, and one that may not have arrived goes once more under its number', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const { m, tab } = await three(NovieTab);
    tab.type('Four'); void tab.send(); await tick(); // no word yet that she has it
    m.she.down = true;
    for (const n of [1, 2, 3, 4]) m.on(n).cut();
    await tick(30);
    assert.deepEqual([tab.snapshot().live.lost, waits(tab)], [true, ['Two r_2', 'Three r_3', 'Four ']]);
    // Meanwhile she has answered two and is at the third.
    m.she.down = false; m.she.runs = ['r_3']; m.she.novie = 'answering';
    m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'novie', 'First.'), line('m_3', 'him', 'Two'), line('m_4', 'novie', 'Second.'), line('m_5', 'him', 'Three')];
    await tab.open(); await tick(20);
    assert.deepEqual([texts(tab), tab.snapshot().live.run, tab.snapshot().live.lost, waits(tab)], [['him One', 'novie First.', 'him Two', 'novie Second.', 'him Three'], 'r_3', false, ['Four ']]);
    const fours = sent(m).filter((b) => b.text === 'Four');
    assert.deepEqual([fours.length, fours[0].message_id], [2, fours[1].message_id]);
    m.say({ event: 'accepted', run: 'r_4' }); await tick();
    assert.deepEqual(waits(tab), ['Four r_4']);
    // She begins on it: her last answer is fetched, and this one goes on as it comes.
    m.she.runs = ['r_4']; m.she.messages.push(line('m_6', 'novie', 'Third.'), line('m_7', 'him', 'Four'));
    m.say({ event: 'text', add: 'Fourth' }); await tick(20);
    assert.deepEqual([texts(tab).slice(-3), tab.snapshot().live.text, tab.snapshot().live.attached, waits(tab), m.waiting()], [['him Three', 'novie Third.', 'him Four'], 'Fourth', true, [], [60000]]);
  });
});

test('one may not have arrived: what he sends next does not overtake it', async () => {
  await withDom(server, {}, async (d) => {
    const { m, tab } = await three(await load(d));
    m.she.send = () => { throw new TypeError('Failed to fetch'); };
    tab.type('Four'); await tab.send(); await tick();
    m.she.send = null;
    tab.type('Five'); void tab.send(); await tick();
    assert.deepEqual([sent(m).map((b) => b.text), waits(tab)], [['One', 'Two', 'Three', 'Four'], ['Two r_2', 'Three r_3', 'Four ', 'Five ']]);
    await whole(m.on(1), 'r_1', 'First.'); await whole(m.on(2), 'r_2', 'Second.');
    m.she.runs = ['r_3'];
    m.on(3).cut(); await tick(20); // she is asked after, and now both leave, in their order
    m.say({ event: 'accepted', run: 'r_4' }); await tick(20);
    assert.deepEqual(sent(m).map((b) => b.text).slice(3), ['Four', 'Four', 'Five']);
    assert.equal(sent(m)[3].message_id, sent(m)[4].message_id);
    tab.close();
  });
});

test('opened after he sent them: the page says how many wait, not which, and never drops one it has just sent', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { runs: ['r_1', 'r_2', 'r_3'], novie: 'answering', messages: [line('m_1', 'him', 'One')] });
    const { tab } = await page(d, m);
    assert.match(d.q('[data-novie-more-wait]').textContent, /^2 more of your messages wait for her\.$/);
    // An asking that began before this message left can't know of it.
    const slow = held(() => status({ runs: ['r_1', 'r_2'], novie: 'answering' }));
    m.she.answer['/status'] = slow.answer;
    await d.act(async () => { void m.next(2000); await tick(); tab.type('New'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_9' }); await tick(); slow.go(); await tick(20); });
    assert.deepEqual([waits(tab), tab.snapshot().more], [['New r_9'], 1]);
    assert.match(d.q('[data-novie-more-wait]').textContent, /^1 more of your messages waits for her\.$/);
    assert.match(d.q('[data-novie-waits]').textContent, /After that, this one\./, 'not next: another one is before it');
  });
});

test('after a reload the page shows what waits in his own words, and what she keeps, and he types nothing twice', async () => {
  const wait = (n, text, more = {}) => ({ run: `r_${n}`, message_id: `id-${n}`, since: Date.now() - 60000 + n, why: 'behind', text, cut: false, ...more });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'answering', runs: ['r_1', 'r_2', 'r_3'], messages: [line('m_1', 'him', 'One')], waiting: [wait(2, 'Two'), wait(3, 'Three')] });
    const { tab } = await page(d, m);
    assert.deepEqual([waits(tab), tab.snapshot().more, texts(tab)], [['Two r_2', 'Three r_3'], 0, ['him One']]);
    assert.deepEqual(d.qa('[data-novie-waits] p span').map((p) => p.textContent), ['She reads this next.', 'After that, this one.']);
    // The next look doesn't list them twice.
    await d.act(async () => { await tab.open(); await tick(); });
    assert.deepEqual(waits(tab), ['Two r_2', 'Three r_3']);
    // Taken back here, although another page has sent it.
    m.she.runs = ['r_1', 'r_2']; m.she.waiting = [wait(2, 'Two')];
    await d.click(d.qa('[data-novie-change]')[1]);
    await d.act(async () => { await tick(20); });
    assert.deepEqual([m.asked.find((a) => a.p === '/stop').body, waits(tab), tab.snapshot().draft], [{ run: 'r_3' }, ['Two r_2'], 'Three']);
    // Her turn to read the second.
    Object.assign(m.she, { runs: ['r_2'], waiting: [], messages: [line('m_1', 'him', 'One'), line('m_2', 'novie', 'First.')] });
    await d.act(async () => { await m.next(2000); });
    assert.deepEqual([texts(tab), tab.snapshot().live.run, waits(tab)], [['him One', 'novie First.', 'him Two'], 'r_2', []]);
  });
  await withDom(server, {}, async (d) => {
    // She sleeps and has read nothing yet: it stands there, though the history doesn't have it. One she keeps over a restart too, with no way to stop it.
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 2400000).toISOString(), runs: ['r_2'], waiting: [wait(1, 'Kept one', { why: 'kept' }), wait(2, 'Good night', { why: 'asleep' })] });
    const { tab } = await page(d, m);
    assert.deepEqual([texts(tab), waits(tab)], [['him Kept one', 'novie back', 'him Good night'], []]);
    assert.match(d.q('[data-novie-kept]').textContent, /asleep.*find this at/i);
    assert.equal(d.q('[data-novie-take-back]'), null);
    // Once she has read it and sleeps over it, the list no longer has it: then she goes on.
    m.she.waiting = [wait(1, 'Kept one', { why: 'kept' })];
    await d.act(async () => { await tab.open(); await tick(); });
    assert.match(d.q('.nt-doing').textContent, /She goes on then/);
    // The next look doesn't list them twice.
    await d.act(async () => { await tab.open(); await tick(); });
    assert.deepEqual(texts(tab), ['him Kept one', 'novie back', 'him Good night']);
  });
  await withDom(server, {}, async (d) => {
    // Only the beginning of a long one: shown as that, and not taken back, because the rest would be lost.
    const m = madeUp();
    Object.assign(m.she, { novie: 'answering', runs: ['r_1', 'r_2'], messages: [line('m_1', 'him', 'One')], waiting: [wait(2, 'Long', { cut: true })] });
    const { tab } = await page(d, m);
    assert.match(d.q('[data-novie-waits]').textContent, /longer than shown here/);
    assert.equal(d.q('[data-novie-take-back]'), null);
    await tab.takeBack('id-2');
    assert.ok(!m.asked.some((a) => a.p === '/stop'));
  });
});

test('Stop from the menus also takes back what waits, and says honestly when it could not', async () => {
  await withDom(server, {}, async (d) => {
    const { useHer } = await d.ssr('/src/v2/data/novie-mood.ts');
    let her;
    function Menu() { her = useHer(); return null; }
    await d.mount(d.React.createElement(Menu));
    const NovieTab = await load(d);
    let m, tab;
    await d.act(async () => { ({ m, tab } = await three(NovieTab)); });
    assert.equal(her.running, true);
    let done;
    await d.act(async () => { done = her.stop(); await tick(20); });
    assert.deepEqual([await done, m.asked.filter((a) => a.p === '/stop').map((a) => a.body.run)], [true, ['r_2', 'r_3', 'r_1']], 'what waits first, or she would go on with it');
    await d.act(async () => { tab.close(); ({ m, tab } = await three(NovieTab)); });
    m.she.answer['/stop'] = () => refuse('away', 503);
    await d.act(async () => { done = her.stop(); await tick(20); });
    assert.equal(await done, false);
    await d.act(async () => { tab.close(); });
  });
});

/** She is at an answer and can be told something. */
async function busy(NovieTab, m = madeUp()) {
  Object.assign(m.she, { steer: true, added: [], waiting: [] });
  const tab = new NovieTab('u1', m.deps);
  await tab.open();
  tab.type('One'); void tab.send(); await tick();
  m.on(1).say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'Hm. ' }); await tick();
  return { m, tab };
}
const told = (tab) => tab.snapshot().told.map((h) => [h.text, h.how].join(' '));
/** Where his words are: they have to be in exactly one of these places. */
const places = (tab, text) => { const s = tab.snapshot(); return [['box', s.draft.includes(text)], ['told', s.told.some((h) => h.text === text)], ['waits', s.waiting.some((w) => w.text === text)], ['talk', him(tab).includes(text)]].filter((x) => x[1]).map((x) => x[0]); };

test('told in the middle of an answer: it stands in the talk at once with what became of it, and nothing is broken off', async () => {
  await withDom(server, {}, async (d) => {
    const { m, tab } = await busy(await load(d));
    tab.type('Look left'); void tab.tellNow(); await tick();
    assert.deepEqual([sent(m)[1], told(tab), tab.snapshot().draft], [{ message_id: 'id-2', text: 'Look left', while: 'steer', run: 'r_1' }, ['Look left going'], '']);
    m.on(2).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
    assert.deepEqual(told(tab), ['Look left thought']);
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    assert.deepEqual(told(tab), ['Look left step']);
    m.on(2).say({ event: 'read' }, { event: 'end' }); m.on(2).cut(); await tick();
    assert.deepEqual([told(tab), tab.snapshot().live.text, m.asked.some((a) => a.p === '/stop')], [['Look left read'], 'Hm. ', false]);
    await whole(m.on(1), 'r_1', 'Found it.');
    assert.deepEqual([texts(tab), told(tab), m.waiting()], [['him One', 'him Look left', 'novie Found it.'], [], []], 'before the answer it went into');
  });
});

test('told, and she ends in the same second: it is her next message, once, and its answer follows on the same line', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const first of ['the reply', 'the word that it came too late']) {
      const { m, tab } = await busy(NovieTab);
      tab.type('Look left'); void tab.tellNow(); await tick();
      m.on(2).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
      if (first === 'the reply') await whole(m.on(1), 'r_1', 'Done.');
      m.on(2).say({ event: 'queued', run: 'r_2' }); await tick(20);
      if (first !== 'the reply') { assert.deepEqual(places(tab, 'Look left'), ['waits'], first); await whole(m.on(1), 'r_1', 'Done.'); }
      assert.deepEqual([places(tab, 'Look left'), tab.snapshot().live.run], [['talk'], 'r_2'], first);
      await whole(m.on(2), 'r_2', 'Left it is.');
      assert.deepEqual([texts(tab), sent(m).length, m.waiting()], [['him One', 'novie Done.', 'him Look left', 'novie Left it is.'], 2, []], first);
    }
    // She was done before he pressed: an ordinary message.
    const { m, tab } = await busy(NovieTab);
    await whole(m.on(1), 'r_1', 'Done.');
    tab.type('Look left'); void tab.tellNow(); await tick();
    assert.deepEqual(sent(m)[1], { message_id: 'id-2', text: 'Look left' });
  });
});

test('told, and it went nowhere: his words are in the box again with the reason, and the same words keep their number', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const code of ['away', 'too_many', 'too_large', 'locked', 'door_failed', 'bad_request', 'not_read']) {
      const { m, tab } = await busy(NovieTab);
      if (code === 'not_read') {
        tab.type('Look left'); void tab.tellNow(); await tick();
        m.on(2).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
        void tab.stop(); await tick();
        tab.type('and more');
        m.on(2).say({ event: 'error', code, retry_after: null }); await tick(20);
      } else {
        m.she.send = () => { tab.type('and more'); return refuse(code, 503); };
        tab.type('Look left'); await tab.tellNow();
        m.she.send = null;
      }
      assert.deepEqual([places(tab, 'Look left'), tab.snapshot().draft], [['box'], 'Look left\n\nand more'], code);
      if (code === 'locked') { assert.equal(tab.snapshot().at, 'locked'); continue; }
      assert.deepEqual([tab.snapshot().note.code, tab.snapshot().note.cameBack, tab.snapshot().live.run], [code, true, 'r_1'], code);
      assert.equal(tab.snapshot().steers, code !== 'bad_request', 'a door that says it doesn\u2019t know it gets no button for it');
      tab.type('Look left'); void tab.send(); await tick();
      // Refused at once, it keeps its number. Stopped before she read it, her door may still know that one and call it already sent.
      assert.equal(sent(m).at(-1).message_id, code === 'not_read' ? 'id-3' : 'id-2', code);
      assert.equal(sent(m).length, 3, 'and nothing was sent by itself');
      tab.close();
    }
  });
});

test('stopped in the middle of a step: what he had told her stands in the talk, she has it with his next message, and the page says so', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { steer: true, added: [], waiting: [] });
    const { tab } = await page(d, m);
    const act = (fn) => d.act(async () => { fn(); await tick(20); });
    const under = () => d.q('[data-novie-next]')?.textContent ?? null;
    const reply = (text, result = 'stopped') => ({ event: 'reply', run: 'r_1', result, text, cut: false, pictures: 0 });
    const NEXT = 'Novie has this for your next message.';
    await d.setValue(d.q('[data-novie-box]'), 'One'); await d.click(d.q('[data-novie-send]'));
    await act(() => m.on(1).say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'Hm. ' }, { event: 'tool', name: 'terminal', state: 'started' }));
    await d.setValue(d.q('[data-novie-box]'), 'Look left'); await d.click(d.q('[data-novie-tell]'));
    await act(() => m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }));
    await d.click(d.q('[data-novie-stop]'));
    await act(() => { m.on(2).say({ event: 'read' }, { event: 'end' }); m.on(2).cut(); });
    assert.equal(d.q('[data-novie-told]').nextElementSibling.textContent, NEXT, 'also before her line has ended');
    await act(() => { m.on(1).say(reply('Hm.'), { event: 'end' }); m.on(1).cut(); });
    assert.deepEqual([texts(tab), told(tab), under(), tab.snapshot().draft], [['him One', 'novie Hm.', 'him Look left'], [], NEXT, '']);
    // Back on the page: the history has it at the same place, and it is still true.
    m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'novie', 'Hm.'), line('m_3', 'him', 'Look left')];
    await act(() => { void tab.open(); });
    assert.deepEqual([texts(tab), under()], [['him One', 'novie Hm.', 'him Look left'], NEXT]);
    // His next message goes: now she has it.
    await d.setValue(d.q('[data-novie-box]'), 'Go on'); await d.click(d.q('[data-novie-send]'));
    await act(() => m.on(3).say({ event: 'accepted', run: 'r_2' }));
    assert.equal(under(), null);
    await d.act(async () => { tab.close(); });
  });
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const next = (tab) => tab.snapshot().lines.filter((l) => l.next).map((l) => l.text);
    const stopped = (m, text = 'Hm.') => { m.on(1).say({ event: 'reply', run: 'r_1', result: 'stopped', text, cut: false, pictures: 0 }, { event: 'end' }); m.on(1).cut(); };
    // The word that she has it comes after the end of her line.
    let { m, tab } = await busy(NovieTab);
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    stopped(m); await tick(20);
    m.on(2).say({ event: 'read' }, { event: 'end' }); m.on(2).cut(); await tick(20);
    assert.deepEqual([texts(tab), next(tab)], [['him One', 'novie Hm.', 'him Look left'], ['Look left']]);
    tab.close();
    // She had gone on with it before he stopped her, or she was never stopped.
    for (const how of ['stopped', 'completed']) {
      ({ m, tab } = await busy(NovieTab));
      tab.type('Look left'); void tab.tellNow(); await tick();
      m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }, { event: 'read' }, { event: 'end' }); m.on(2).cut(); await tick();
      if (how === 'stopped') { m.on(1).say({ event: 'text', add: 'Left, then. ' }); await tick(); stopped(m, 'Hm. Left, then.'); await tick(20); } else await whole(m.on(1), 'r_1', 'Found it.');
      assert.deepEqual([texts(tab).slice(0, 2), next(tab)], [['him One', 'him Look left'], []], how);
      tab.close();
    }
    // Read, and then only the end of her answer: it was not stopped, so nothing is promised.
    ({ m, tab } = await busy(NovieTab));
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }, { event: 'read' }, { event: 'end' }); m.on(2).cut(); await tick();
    m.on(1).say({ event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Hm.', cut: false, pictures: 0 }, { event: 'end' }); m.on(1).cut(); await tick(20);
    assert.deepEqual([texts(tab), next(tab)], [['him One', 'him Look left', 'novie Hm.'], []]);
    tab.close();
    // Her line is gone: he stops her, and the history says the rest. Meanwhile his first message is there once.
    ({ m, tab } = await busy(NovieTab));
    m.she.runs = ['r_1'];
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'him', 'Look left')];
    m.on(1).cut(); m.on(2).cut(); await tick(30);
    assert.deepEqual(texts(tab), ['him One', 'him Look left'], 'nothing twice while she goes on');
    tab.close();
    ({ m, tab } = await busy(NovieTab));
    m.she.runs = ['r_1']; m.she.messages = [line('m_1', 'him', 'One')];
    m.she.added = [{ run: 'r_1', message_id: 'id-2', since: Date.now(), at: 'step', text: 'Look left', cut: false }];
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(1).cut(); m.on(2).cut(); await tick(30);
    assert.deepEqual(told(tab), ['Look left step']);
    Object.assign(m.she, { runs: [], added: [], messages: [line('m_1', 'him', 'One'), line('m_2', 'him', 'Look left')] });
    await tab.stop(); await tick(30);
    assert.deepEqual([texts(tab), next(tab), told(tab), tab.snapshot().draft], [['him One', 'him Look left'], ['Look left'], [], '']);
    tab.close();
  });
});

test('told, and the line breaks: the words stay in sight while it is found out, and end in exactly one place', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const after = {
      'she has it': [(m) => { m.she.added = [{ run: 'r_1', message_id: 'id-2', since: Date.now(), at: 'step', text: 'Look left', cut: false }]; }, 'told'],
      'she has read it': [(m) => { m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'him', 'Look left')]; }, 'told'],
      'it waits now': [(m) => { m.she.runs = ['r_1', 'r_2']; m.she.waiting = [{ run: 'r_2', message_id: 'id-2', since: Date.now(), why: 'behind', text: 'Look left', cut: false }]; }, 'waits'],
      'it never came': [() => {}, 'box'],
    };
    for (const [what, [set, where]] of Object.entries(after)) {
      const { m, tab } = await busy(NovieTab);
      m.she.runs = ['r_1'];
      tab.type('Look left'); void tab.tellNow(); await tick();
      m.she.down = true; m.on(2).cut(); await tick(20);
      assert.deepEqual([told(tab), m.waiting()], [['Look left asking'], [60000, 2000]], what);
      await m.next(2000); // still nothing
      assert.deepEqual([places(tab, 'Look left'), m.waiting()], [['told'], [60000, 5000]], what);
      m.she.down = false; set(m);
      await m.next(5000); await tick(10);
      if (where === 'box') { assert.deepEqual(places(tab, 'Look left'), ['told'], 'one look is not enough'); await m.next(2000); await tick(10); }
      assert.deepEqual([places(tab, 'Look left'), tab.snapshot().live.text], [where ? [where] : [], 'Hm. '], `${what}: her own line goes on`);
      if (what === 'she has it') { m.she.added = []; m.she.messages = [line('m_1', 'him', 'One'), line('m_2', 'him', 'Look left')]; await m.next(5000); await tick(10); assert.deepEqual(told(tab), ['Look left read'], 'and then she has read it'); }
      if (/read|has it/.test(what)) { await whole(m.on(1), 'r_1', 'Found it.'); assert.deepEqual([texts(tab), told(tab)], [['him One', 'him Look left', 'novie Found it.'], []], `${what}: before the answer it went into`); }
      if (where === 'box') assert.deepEqual([tab.snapshot().note.code, tab.snapshot().note.cameBack], ['lost', true]);
      tab.close();
    }
    // Everything broke, and he comes back.
    const { m, tab } = await busy(NovieTab);
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    m.she.down = true; m.on(1).cut(); m.on(2).cut(); await tick(30);
    assert.deepEqual(places(tab, 'Look left'), ['told']);
    Object.assign(m.she, { down: false, runs: [], messages: [line('m_1', 'him', 'One'), line('m_2', 'him', 'Look left'), line('m_3', 'novie', 'Found it.')] });
    await tab.open(); await tick(20);
    assert.deepEqual([texts(tab), told(tab), tab.snapshot().draft], [['him One', 'him Look left', 'novie Found it.'], [], '']);
    tab.close();
  });
});

test('told in a long thought: when a step begins the same hint says so, also after a reload; a restart of her door brings it back into the box, never out by itself', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const hint = (at) => [{ run: 'r_1', message_id: 'id-7', since: Date.now() - 5000, at, text: 'Look left', cut: false }];
    Object.assign(m.she, { steer: true, waiting: [], runs: ['r_1'], novie: 'answering', messages: [line('m_1', 'him', 'One')], added: hint('thought') });
    const { tab } = await page(d, m);
    const under = () => d.q('[data-novie-told]').nextElementSibling.textContent;
    assert.match(under(), /in the middle of one long thought/);
    m.she.added = hint('step');
    await d.act(async () => { await tab.open(); await tick(); });
    assert.deepEqual([under(), d.qa('[data-novie-told]').length], ['Novie reads this at the next step.', 1]);
    await d.act(async () => { tab.close(); });
  });
  await withDom(server, {}, async (d) => {
    const { m, tab } = await busy(await load(d));
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    assert.deepEqual(told(tab), ['Look left step']);
    // Her door starts again: every line breaks, it no longer knows the hint nor the answer, but it does know the number.
    Object.assign(m.she, { runs: [], added: [], messages: [line('m_1', 'him', 'One')] });
    m.on(1).cut(); m.on(2).cut(); await tick(30);
    for (let i = 0; i < 3 && tab.snapshot().told.length; i += 1) { await m.next(2000); await tick(10); }
    assert.deepEqual([places(tab, 'Look left'), tab.snapshot().draft, sent(m).length], [['box'], 'Look left', 2]);
    void tab.send(); await tick();
    assert.deepEqual([sent(m).length, sent(m)[2].message_id === sent(m)[1].message_id, 'while' in sent(m)[2]], [3, false, false]);
    tab.close();
  });
});

test('a hint she has not read outlives a reload and a closed tab on this device, for his account only, and is gone once it is anywhere else', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), KEY = 'noevia.v2.novieTab.hints';
    const stored = () => JSON.parse(d.w.localStorage.getItem(KEY) ?? 'null')?.hints.map((h) => h.text) ?? [];
    /** The tab is closed and opened again a minute later: the old object is simply gone. */
    const again = async (user, set) => { const m = madeUp(); m.deps.now = () => Date.now() + 60000; Object.assign(m.she, { steer: true, added: [], waiting: [], ...set }); const tab = new NovieTab(user, m.deps); await tab.open(); await tick(10); return { m, tab }; };
    const tell = async () => { const b = await busy(NovieTab); b.tab.type('Look left'); void b.tab.tellNow(); await tick(); return b; };
    const one = { ...line('m_1', 'him', 'One'), at: new Date(Date.now() - 1000).toISOString() };

    // Her door was restarted and has forgotten it: looked for twice, then in the box, and no longer on the device.
    let old = await tell();
    assert.deepEqual(stored(), ['Look left'], 'before anybody has answered');
    old.m.on(2).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
    assert.deepEqual(stored(), ['Look left']);
    let { m, tab } = await again('u1', { messages: [one] });
    assert.deepEqual([places(tab, 'Look left'), tab.snapshot().draft], [['told'], '']);
    await m.next(2000); await tick(10);
    assert.deepEqual([places(tab, 'Look left'), stored(), sent(m)], [['box'], [], []], 'and nothing goes by itself');
    tab.close(); old.tab.close();

    // She still has it; then she has read it.
    old = await tell();
    const added = [{ run: 'r_1', message_id: 'id-2', since: Date.now(), at: 'step', text: 'Look left', cut: false }];
    ({ m, tab } = await again('u1', { runs: ['r_1'], messages: [one], added }));
    assert.deepEqual([told(tab), stored()], [['Look left step'], ['Look left']], 'once, not twice');
    Object.assign(m.she, { added: [], messages: [one, line('m_2', 'him', 'Look left')] });
    await tab.open(); await tick(10);
    assert.deepEqual([told(tab), stored()], [[], []]);
    tab.close(); old.tab.close();

    // On its own line: read, too late, refused, stopped. Each time it leaves the device.
    for (const [what, end] of Object.entries({ read: [{ event: 'read' }, { event: 'end' }], queued: [{ event: 'queued', run: 'r_2' }], refused: [{ event: 'error', code: 'away', retry_after: null }], stopped: [{ event: 'error', code: 'not_read', retry_after: null }] })) {
      const b = await tell();
      assert.deepEqual(stored(), ['Look left'], what);
      b.m.on(2).say(...end); await tick(10);
      assert.deepEqual(stored(), [], what);
      b.tab.close();
    }

    // Somebody else on this device, and a sign-out.
    const { claimDeviceState, clearDeviceState } = await d.ssr('/src/shared/account-device-state.ts');
    old = await tell();
    ({ tab } = await again('u2', {}));
    assert.deepEqual([told(tab), stored()], [[], ['Look left']], 'not shown to another account');
    claimDeviceState('u2');
    assert.deepEqual(stored(), [], 'and gone once it has signed in');
    tab.close(); old.tab.close();
    claimDeviceState('u1');
    old = await tell();
    assert.deepEqual(stored(), ['Look left']);
    clearDeviceState();
    assert.deepEqual(stored(), []);
    old.tab.close();
    // An ordinary message is still never written down.
    const plain = await busy(NovieTab);
    plain.tab.type('Two'); void plain.tab.send(); await tick();
    assert.ok(!Array.from({ length: d.w.localStorage.length }, (_, i) => d.w.localStorage.getItem(d.w.localStorage.key(i))).some((v) => /Two|"One/.test(v)));
    plain.tab.close();
  });
});

test('told, then a reload, a lock, or two presses: nothing is lost and nothing goes twice', async () => {
  await withDom(server, {}, async (d) => {
    // A reload: her door says what she has and hasn't read.
    const m = madeUp();
    Object.assign(m.she, { steer: true, waiting: [], runs: ['r_1'], novie: 'answering', messages: [line('m_1', 'him', 'One')], added: [{ run: 'r_1', message_id: 'id-7', since: Date.now() - 5000, at: 'thought', text: 'Look left', cut: false }] });
    const { tab } = await page(d, m);
    assert.equal(d.q('[data-novie-told="thought"]').textContent, 'Look left');
    assert.match(d.text(), /in the middle of one long thought\. This waits until the next step or the end\./);
    assert.ok(!d.q('[data-novie-take-back]') && !d.q('[data-novie-queue]'), 'taking it back would end her whole answer');
    await d.act(async () => { tab.close(); });
  });
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    let { m, tab } = await busy(NovieTab);
    // The unlock runs out while its line is broken.
    tab.type('Look left'); void tab.tellNow(); await tick();
    m.she.unlocked = false; m.on(2).cut(); await tick(20);
    assert.deepEqual([tab.snapshot().at, tab.snapshot().told.length], ['locked', 1]);
    m.she.runs = ['r_1'];
    m.on(1).cut(); await tick(20);
    await tab.unlock(); await tick(20);
    await m.next(2000); await tick(10);
    assert.deepEqual([tab.snapshot().at, places(tab, 'Look left')], ['open', ['box']], 'she never had it');
    tab.close();
    ({ m, tab } = await busy(NovieTab));
    tab.type('Look left'); void tab.tellNow(); void tab.tellNow(); void tab.send(); await tick();
    assert.equal(sent(m).filter((b) => b.text === 'Look left').length, 1);
    // His session runs out before she has said a word about it: it is among what he wrote and she may not have.
    assert.equal(tab.unsent().draft, 'Look left');
    m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick();
    assert.equal(tab.unsent(), null);
    tab.close();
  });
});

test('a hint is never cut: over 4 KB it can only wait, he is told while he writes, and one that is known only in part says so', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { steer: true, added: [], waiting: [] });
    const { tab } = await page(d, m);
    const write = (text) => d.setValue(d.q('[data-novie-box]'), text);
    await write('One'); await d.click(d.q('[data-novie-send]'));
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
    const seen = () => [!!d.q('[data-novie-tell]'), d.q('[data-novie-long]')?.textContent ?? null, !!d.q('[data-novie-send="later"]')];
    const LONG = 'This is too long to tell Novie now. She can read it when she is done.';
    // What counts is the size it has on the way, not the number of letters.
    for (const [text, long] of [['a'.repeat(4096), false], ['a'.repeat(4097), true], ['\u00e4'.repeat(2048), false], ['\u00e4'.repeat(2049), true], [`${'\ud83c\udf4b'.repeat(1024)}  `, false], ['\ud83c\udf4b'.repeat(1025), true]]) {
      await write(text);
      assert.deepEqual(seen(), [!long, long ? LONG : null, true], `${text.slice(0, 2)} ${text.length}`);
    }
    await d.act(async () => { await tab.tellNow(); });
    assert.deepEqual([sent(m).length, tab.snapshot().draft.length], [1, 2050], 'nothing leaves, and it stays in the box');
    await d.click(d.q('[data-novie-send="later"]'));
    assert.deepEqual([sent(m)[1].text.length, 'while' in sent(m)[1]], [2050, false], 'whole, as a message that waits');
    // Back after a reload, whole: 4 KB of it and not a letter less.
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_2' }); await tick(); });
    const most = `${'b'.repeat(4095)}c`;
    await write(most); await d.click(d.q('[data-novie-tell]'));
    await d.act(async () => { m.on(3).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick(); m.on(3).say({ event: 'error', code: 'not_read', retry_after: null }); await tick(20); });
    assert.equal(tab.snapshot().draft, most);
    await d.act(async () => { tab.close(); });
  });
  await withDom(server, {}, async (d) => {
    // Sent by something that knows no such limit: the page has only the beginning, and says it, there and back in the box.
    const m = madeUp();
    Object.assign(m.she, { steer: true, waiting: [], runs: ['r_1'], novie: 'answering', messages: [line('m_1', 'him', 'One')], added: [{ run: 'r_1', message_id: 'id-9', since: Date.now() - 5000, at: 'step', text: 'Look left', cut: true }] });
    const { tab } = await page(d, m);
    assert.match(d.q('[data-novie-told]').nextElementSibling.textContent, /longer than shown here/);
    m.she.added = [];
    for (let i = 0; i < 3 && tab.snapshot().told.length; i += 1) await d.act(async () => { await tab.open(); await tick(10); });
    assert.equal(tab.snapshot().draft, 'Look left');
    assert.match(d.q('[data-novie-note]').textContent, /in the box.*longer than shown here/i);
    await d.act(async () => { tab.close(); });
  });
});

test('Stop from the menus: a hint that comes back stands in its place among what waited', async () => {
  await withDom(server, {}, async (d) => {
    const { useHer } = await d.ssr('/src/v2/data/novie-mood.ts');
    let her;
    function Menu() { her = useHer(); return null; }
    await d.mount(d.React.createElement(Menu));
    const NovieTab = await load(d);
    let m, tab;
    await d.act(async () => { ({ m, tab } = await busy(NovieTab)); });
    m.she.messages = [line('m_1', 'him', 'One')];
    tab.type('Two'); void tab.send(); await tick(); m.on(2).say({ event: 'accepted', run: 'r_2' }); await tick();
    tab.type('Look left'); void tab.tellNow(); await tick(); m.on(3).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
    tab.type('Three'); void tab.send(); await tick(); m.on(4).say({ event: 'accepted', run: 'r_3' }); await tick();
    const stopped = (n, run) => { m.on(n).say({ event: 'reply', run, result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); };
    await d.act(async () => { void her.stop(); await tick(); stopped(4, 'r_3'); await tick(20); m.on(3).say({ event: 'error', code: 'not_read', retry_after: null }); await tick(20); stopped(2, 'r_2'); await tick(20); });
    assert.equal(tab.snapshot().draft, 'Two\n\nLook left\n\nThree');
    await d.act(async () => { tab.close(); });
  });
});

test('two buttons with words while she works, Stop beside them; no "Tell Novie now" where her door can\u2019t or while she sleeps', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { steer: true, added: [], waiting: [] });
    const { tab } = await page(d, m);
    const write = async (text) => { await d.setValue(d.q('[data-novie-box]'), text); };
    await write('One'); await d.click(d.q('[data-novie-send]'));
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
    assert.equal(d.q('[data-novie-tell]'), null, 'nothing typed, nothing to say');
    await write('Look left');
    const group = d.q('.nt-box .nt-acts');
    assert.deepEqual([...group.children].map((b) => b.textContent || b.getAttribute('aria-label')), ['Stop', 'Tell Novie now', 'Send when Novie is done']);
    await d.click(d.q('[data-novie-tell]'));
    await d.act(async () => { m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); await tick(); });
    assert.match(d.q('[data-novie-told]').nextElementSibling.textContent, /^Novie reads this at the next step\.$/);
    await d.act(async () => { m.on(2).say({ event: 'read' }, { event: 'end' }); m.on(2).cut(); await tick(); });
    assert.match(d.q('[data-novie-told]').nextElementSibling.textContent, /^Novie has read this\.$/);
    await write('More');
    await d.act(async () => { m.on(1).say({ event: 'asleep', until: soon() }); await tick(); });
    assert.deepEqual([d.q('[data-novie-tell]'), !!d.q('[data-novie-send="later"]')], [null, true]);
    await d.act(async () => { tab.close(); });
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp(); // the door of today
    const { tab } = await page(d, m);
    await d.setValue(d.q('[data-novie-box]'), 'One'); await d.click(d.q('[data-novie-send]'));
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
    await d.setValue(d.q('[data-novie-box]'), 'Look left');
    assert.deepEqual([d.q('[data-novie-tell]'), d.q('[data-novie-send="later"]').textContent], [null, 'Send when Novie is done']);
    await d.act(async () => { tab.close(); });
  });
});

test('Stop from the menus: his words are in the box as he wrote them, whichever comes back first', async () => {
  await withDom(server, {}, async (d) => {
    const { useHer } = await d.ssr('/src/v2/data/novie-mood.ts');
    let her;
    function Menu() { her = useHer(); return null; }
    await d.mount(d.React.createElement(Menu));
    const NovieTab = await load(d);
    const stopped = (m, n) => { m.on(n).say({ event: 'reply', run: `r_${n}`, result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); };
    for (const order of [[2, 3], [3, 2]]) {
      let m, tab;
      await d.act(async () => { ({ m, tab } = await three(NovieTab)); });
      m.she.messages = [line('m_1', 'him', 'One')];
      tab.type('and this');
      await d.act(async () => { void her.stop(); await tick(); for (const n of order) { stopped(m, n); await tick(20); } });
      assert.equal(tab.snapshot().draft, 'Two\n\nThree\n\nand this', String(order));
      // Sent, and nothing of it comes back with the next one.
      await d.act(async () => { void tab.send(); await tick(); m.on(4).say({ event: 'accepted', run: 'r_4' }); await tick(); void tab.takeBack(tab.snapshot().waiting[0].id); await tick(); stopped(m, 4); await tick(20); });
      assert.equal(tab.snapshot().draft, 'Two\n\nThree\n\nand this', String(order));
      await d.act(async () => { tab.close(); });
    }
    // After a reload there is no line of theirs; the answers come in any order.
    const wait = (n, text) => ({ run: `r_${n}`, message_id: `id-w${n}`, since: Date.now() - 60000 + n, why: 'behind', text, cut: false });
    for (const slow of [2, 3]) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps), late = held(() => new Response('{"stopping":true}', { status: 200 }));
      Object.assign(m.she, { novie: 'answering', runs: ['r_1', 'r_2', 'r_3'], messages: [line('m_1', 'him', 'One')], waiting: [wait(2, 'Two'), wait(3, 'Three')] });
      await d.act(async () => { await tab.open(); await tick(); });
      m.she.answer['/stop'] = () => (m.asked.at(-1).body.run === `r_${slow}` ? late.answer() : new Response('{"stopping":true}', { status: 200 }));
      await d.act(async () => { void her.stop(); await tick(20); late.go(); await tick(30); });
      assert.equal(tab.snapshot().draft, 'Two\n\nThree', `r_${slow} is slow`);
      await d.act(async () => { tab.close(); });
    }
  });
});

test('found again after a reload: the next message is refused, and her answer, her question and what Stop reaches stay', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const code of ['too_large', 'too_many', 'away', 'door_failed']) for (const waiting of [true, false]) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps), what = `${code}, ${waiting ? 'one waits' : 'alone'}`;
      Object.assign(m.she, { novie: 'answering', runs: ['r_1'], waiting: [], messages: [line('m_1', 'him', 'One')], approval: card() });
      await tab.open(); await tick();
      if (waiting) {
        tab.type('Two'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_2' }); await tick();
        m.she.runs = ['r_1', 'r_2'];
      }
      m.she.send = () => refuse(code, 503);
      tab.type('Long'); await tab.send(); await tick(20);
      const { live, draft, note } = tab.snapshot();
      assert.deepEqual([live?.run, tab.snapshot().card?.request, waits(tab), draft, note.code, texts(tab)], ['r_1', 'a_1', waiting ? ['Two r_2'] : [], 'Long', code, ['him One']], what);
      void tab.stop(); await tick();
      assert.deepEqual(m.asked.filter((a) => a.p === '/stop').map((a) => a.body.run), ['r_1'], `${what}: Stop reaches the one he sees`);
      tab.close();
    }
  });
});

test('while she works the button says that it waits; what waits stands above the box, can be changed or taken back, and what Stop does is said', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    const later = () => d.q('[data-novie-send="later"]');
    const send = async (text) => { await d.setValue(d.q('[data-novie-box]'), text); await d.click(d.q('[data-novie-send]')); };
    await send('One');
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
    assert.ok(d.q('[data-novie-stop]') && !d.q('[data-novie-send]'));
    await d.setValue(d.q('[data-novie-box]'), 'Two');
    assert.equal(later().textContent, 'Send when Novie is done');
    assert.ok(d.q('[data-novie-stop]'), 'Stop is a button of its own');
    await d.click(later());
    assert.equal(d.q('[data-novie-waits]').textContent, 'TwoSending…', 'nothing to take back before she has it');
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_2' }); await tick(); });
    await send('Three');
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_3' }); await tick(); });
    assert.deepEqual(d.qa('[data-novie-waits] p span').map((p) => p.textContent), ['She reads this next.', 'After that, this one.']);
    assert.match(d.q('[data-novie-after-stop]').textContent, /^This waits until Novie is done\. Stop ends only her answer; then she reads the next one\.$/);
    const queue = d.q('[data-novie-queue]');
    assert.ok(!d.q('.nt-scroll').contains(queue) && queue.compareDocumentPosition(d.q('.nt-box')) & 4, 'above the box, not in the talk');
    const stopped = async (n) => { await d.act(async () => { m.on(n).say({ event: 'reply', run: `r_${n}`, result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); await tick(20); }); };
    // Taken back: gone from her, and one press still brings the words into the box.
    await d.click(d.q('[data-novie-take-back]'));
    await stopped(2);
    assert.deepEqual([d.q('[data-novie-box]').value, d.qa('[data-novie-waits]').length], ['', 1]);
    assert.match(d.q('[data-novie-took-back]').textContent, /Taken back\. She won\u2019t read it\./);
    await d.click(d.q('[data-novie-took-back] button'));
    assert.deepEqual([d.q('[data-novie-box]').value, d.q('[data-novie-took-back]')], ['Two', null]);
    // Changed: into the box at once.
    await d.click(d.q('[data-novie-change]'));
    await stopped(3);
    assert.deepEqual([d.q('[data-novie-box]').value, d.q('[data-novie-queue]')], ['Three\n\nTwo', null]);
    assert.equal(d.qa('[data-novie-him]').length, 1);
    // Stop ends only her answer; what waits is read next.
    await send('Four');
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_4' }); await tick(); });
    await d.click(d.q('[data-novie-stop]'));
    assert.deepEqual(m.asked.filter((a) => a.p === '/stop').at(-1).body, { run: 'r_1' });
    await d.act(async () => { m.on(1).say({ event: 'reply', run: 'r_1', result: 'stopped', code: null, text: 'On', cut: false, pictures: 0 }, { event: 'end' }); m.on(1).cut(); await tick(20); });
    assert.deepEqual([tab.snapshot().live.run, waits(tab), d.qa('[data-novie-him]').at(-1).textContent], ['r_4', [], 'Four']);
    await d.act(async () => { tab.close(); });
  });
});

test('the network goes in mid-answer: she is asked after until it is back, and her answer is there without him doing anything', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const broken = async () => {
      const m = madeUp(), tab = new NovieTab('u1', m.deps);
      await tab.open();
      tab.type('Hello');
      const done = tab.send();
      await tick();
      m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'One ' });
      await tick();
      m.she.down = true; m.cut(); await done; await tick();
      return { m, tab };
    };
    let { m, tab } = await broken();
    assert.deepEqual([tab.snapshot().live.lost, tab.snapshot().live.text, him(tab), m.waiting()], [true, 'One ', ['Hello'], [2000]], 'what she had said stays');
    await m.next(2000); await m.next(5000); await m.next(10000); await m.next(30000);
    assert.deepEqual([tab.snapshot().live.lost, m.waiting()], [true, [30000]], 'it goes on asking, less often');
    m.she.down = false;
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'One two three.')];
    await m.next(30000);
    assert.deepEqual([tab.snapshot().live, tab.snapshot().lines.map((l) => l.text), tab.snapshot().draft, m.waiting()], [null, ['Hello', 'One two three.'], '', []]);

    // She is still at it when the network is back.
    ({ m, tab } = await broken());
    m.she.down = false; m.she.runs = ['r_1']; m.she.novie = 'answering'; m.she.messages = [line('m_1', 'him', 'Hello')];
    await m.next(2000);
    assert.deepEqual([tab.snapshot().live.lost, tab.snapshot().live.run, m.waiting()], [false, 'r_1', [2000]]);
    m.she.runs = []; m.she.novie = 'awake';
    await m.next(2000);
    assert.deepEqual(m.waiting(), [2000], 'her last words can take a moment');
    m.she.messages.push(line('m_2', 'novie', 'One two three.'));
    await m.next(2000);
    assert.deepEqual([tab.snapshot().live, tab.snapshot().lines.at(-1).text, m.waiting()], [null, 'One two three.', []]);

    // He simply writes on: her earlier answer comes first, then his next words.
    ({ m, tab } = await broken());
    m.she.down = false;
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'First answer.')];
    tab.type('And?');
    const two = tab.send();
    await tick(20);
    m.say({ event: 'accepted', run: 'r_2' }, { event: 'reply', run: 'r_2', result: 'completed', text: 'Second answer.', cut: false, pictures: 0 }, { event: 'end' });
    m.cut(); await two;
    assert.deepEqual(tab.snapshot().lines.map((l) => l.text), ['Hello', 'First answer.', 'And?', 'Second answer.']);
    // Still no network: they wait in the box.
    ({ m, tab } = await broken());
    tab.type('And?');
    await tab.send();
    assert.deepEqual([tab.snapshot().draft, sent(m).length, tab.snapshot().note.code], ['And?', 1, 'lost']);
  });
});

test('the page says that the line is gone, and asks at once when the device is on line again', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    tab.type('Hello');
    await d.act(async () => { void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'One ' }); await tick(); m.she.down = true; m.cut(); await tick(20); });
    assert.match(d.q('.nt-bar small').textContent, /No connection/);
    assert.match(d.q('.nt-doing').textContent, /connection is gone/);
    assert.ok(d.q('[data-novie-send]') && !d.q('[data-novie-stop]'), 'there is nothing Stop could reach');
    m.she.down = false;
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'One two three.')];
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('online')); await tick(20); });
    assert.match(d.q('[data-novie-said]').textContent, /One two three\./);
    assert.match(d.q('.nt-bar small').textContent, /Awake/);
    // Three looks at once leave one round of asking behind.
    m.she.runs = ['r_1']; m.she.novie = 'answering';
    await d.act(async () => { await Promise.all([tab.open(), tab.open(), tab.open()]); await tick(); });
    assert.deepEqual(m.waiting(), [2000]);
  });
});

test('asleep, and found again: the page says until when, and stops saying it when her hour is over', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 2400000).toISOString(), runs: ['r_1'], messages: [line('m_1', 'him', 'Good night')] });
    await page(d, m);
    assert.match(d.q('.nt-bar small').textContent, /Asleep until/);
    assert.match(d.q('.nt-doing').textContent, /^Asleep until \d+:\d\d.*\. She has your message, and it goes on then\.$/, 'whether she had begun, nobody says');
    assert.deepEqual(m.waiting(), [60000]);
    await d.click(d.q('[data-novie-stop]'));
    await d.act(async () => { await tick(); });
    assert.deepEqual(m.waiting(), [2000], 'Stop is not something to wait a minute for');
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 2400000).toISOString(), runs: ['r_1'], messages: [line('m_1', 'him', 'Good night')] });
    await page(d, m);
    Object.assign(m.she, { novie: 'answering', wakes: null });
    await d.act(async () => { await m.next(60000); });
    assert.match(d.q('.nt-bar small').textContent, /Answering/);
    assert.match(d.q('.nt-doing').textContent, /Still answering/);
  });
  await withDom(server, {}, async (d) => {
    // Nothing runs: she is asked again when she wakes, and now and then if she sleeps longer.
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 600000).toISOString() });
    await page(d, m);
    const [ms] = m.waiting();
    assert.ok(m.waiting().length === 1 && ms > 590000 && ms < 603000, JSON.stringify(m.waiting()));
    m.she.wakes = new Date(Date.now() - 1000).toISOString();
    await d.act(async () => { await m.next(ms); });
    assert.deepEqual(m.waiting(), [30000]);
    Object.assign(m.she, { novie: 'awake', wakes: null });
    await d.act(async () => { await m.next(30000); });
    assert.doesNotMatch(d.q('.nt-bar small').textContent, /Asleep/);
    assert.deepEqual(m.waiting(), [], 'and then nobody is asked for nothing');
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.novie = 'away';
    const { tab } = await page(d, m);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    m.she.novie = 'awake';
    await d.act(async () => { await m.next(30000); });
    assert.doesNotMatch(d.q('.nt-bar small').textContent, /Not answering/);
    // The same when only his message found out.
    m.she.send = () => refuse('away', 503);
    tab.type('Hello');
    await d.act(async () => { await tab.send(); });
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    await d.act(async () => { await m.next(30000); });
    assert.doesNotMatch(d.q('.nt-bar small').textContent, /Not answering/);
    assert.deepEqual([tab.snapshot().draft, tab.snapshot().note.cameBack], ['Hello', true], 'his words stay in the box');
  });
});

/** He says "Hello" and her answer fails, for this reason. */
async function ends(m, tab, code, text = 'Half', words = 'Hello') {
  tab.type(words);
  const done = tab.send();
  await tick();
  m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'Half' }, { event: 'reply', run: 'r_1', result: 'failed', ...(code === undefined ? {} : { code }), text, cut: false, pictures: 0 }, { event: 'end' });
  m.cut();
  await done; await tick();
}
const texts = (tab) => tab.snapshot().lines.map((l) => [l.who, l.text, l.why].filter(Boolean).join(' '));

test('she keeps his message: it is never offered again, it stays on the page, and her answer comes by itself', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = [{ ...line('m_0', 'novie', 'Before.'), at: new Date(Date.now() - 600000).toISOString() }];
    const { tab } = await page(d, m);
    m.she.novie = 'away';
    await d.act(async () => { await ends(m, tab, 'kept', ''); });
    assert.match(d.q('[data-novie-failed="kept"]').textContent, /She has your message and answers it/);
    assert.doesNotMatch(d.q('.nt').textContent, /again/i);
    assert.deepEqual([tab.snapshot().draft, tab.snapshot().note, m.waiting()], ['', null, [30000]]);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    // Her service is away with it: the history doesn't know it yet.
    await d.act(async () => { await m.next(30000); });
    assert.deepEqual(texts(tab), ['novie Before.', 'him Hello', 'novie kept']);
    // It is there, and she hasn't got to it. "Awake" is no reason to stop looking.
    m.she.novie = 'awake';
    m.she.messages.push(line('m_1', 'him', 'Hello'));
    await d.act(async () => { await m.next(30000); });
    assert.deepEqual([texts(tab), m.waiting()], [['novie Before.', 'him Hello', 'novie back'], [30000]]);
    assert.doesNotMatch(d.q('.nt').textContent, /restarting|again/i, 'she is there, so nothing says that she is restarting');
    assert.match(d.q('[data-novie-failed="back"]').textContent, /^She has your message\./);
    m.she.messages.push(line('m_2', 'novie', 'Here I am.'));
    await d.act(async () => { await m.next(30000); });
    assert.deepEqual([texts(tab), m.waiting()], [['novie Before.', 'him Hello', 'novie Here I am.'], []]);
    assert.equal(sent(m).length, 1);
  });
  await withDom(server, {}, async (d) => {
    // He writes on meanwhile: each message keeps its own place and its own answer.
    const m = madeUp(), tab = new (await load(d))('u1', m.deps);
    await tab.open();
    await ends(m, tab, 'kept', '');
    tab.type('And?');
    const two = tab.send();
    await tick();
    m.say({ event: 'accepted', run: 'r_2' }, { event: 'reply', run: 'r_2', result: 'completed', code: null, text: 'Yes.', cut: false, pictures: 0 }, { event: 'end' });
    m.cut(); await two;
    const later = (s) => new Date(Date.now() + s * 1000).toISOString();
    m.she.messages = [{ ...line('m_3', 'him', 'And?'), at: later(5) }, { ...line('m_4', 'novie', 'Yes.'), at: later(6) }];
    await m.next(30000);
    assert.deepEqual(texts(tab), ['him Hello', 'novie back', 'him And?', 'novie Yes.']);
    // Taken over into the history, and still not answered: the answer to the next message is not hers to this one.
    const mine = { ...line('m_1', 'him', 'Hello'), at: later(1) };
    m.she.messages = [mine, ...m.she.messages];
    await m.next(30000);
    assert.deepEqual([texts(tab), m.waiting()], [['him Hello', 'novie back', 'him And?', 'novie Yes.'], [30000]]);
    m.she.messages = m.she.messages.slice(1);
    m.she.messages.push({ ...line('m_5', 'him', 'Hello'), at: later(60) }, { ...line('m_6', 'novie', 'Hi.'), at: later(61) });
    await m.next(30000);
    assert.deepEqual([texts(tab), m.waiting()], [['him And?', 'novie Yes.', 'him Hello', 'novie Hi.'], []]);
  });
});

test('two kept at once are both answered, a refused message does not call the looking off, and after an hour the page says that nothing came', async () => {
  const at = (s) => new Date(Date.now() + s * 1000).toISOString();
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    let m = madeUp(), tab = new NovieTab('u1', m.deps);
    await tab.open();
    await ends(m, tab, 'kept', '');
    await ends(m, tab, 'kept', '', 'And?');
    const his = [{ ...line('m_1', 'him', 'Hello'), at: at(1) }, { ...line('m_2', 'him', 'And?'), at: at(2) }];
    m.she.messages = [...his, { ...line('m_3', 'novie', 'One.'), at: at(3) }];
    await m.next(30000);
    assert.equal(tab.snapshot().lines.filter((l) => l.why === 'back').length, 1, 'one answer for two: she is not done');
    m.she.messages = [...his, { ...line('m_3', 'novie', 'One.'), at: at(3) }, { ...line('m_4', 'novie', 'Two.'), at: at(4) }];
    await m.next(30000);
    assert.deepEqual([texts(tab), m.waiting()], [['him Hello', 'him And?', 'novie One.', 'novie Two.'], []]);

    for (const code of ['too_many', 'door_failed', 'too_large', 'away']) {
      m = madeUp(); tab = new NovieTab('u1', m.deps);
      await tab.open();
      await ends(m, tab, 'kept', '');
      m.she.send = () => refuse(code, 503);
      tab.type('And?'); await tab.send();
      assert.deepEqual([m.waiting(), tab.snapshot().draft], [[30000], 'And?'], code);
      m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'Here I am.')];
      await m.next(30000);
      assert.deepEqual([texts(tab), tab.snapshot().draft], [['him Hello', 'novie Here I am.'], 'And?'], code);
    }
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    m.she.messages = [line('m_1', 'him', 'Hello')];
    await d.act(async () => { await ends(m, tab, 'kept', ''); });
    let looks = 0;
    await d.act(async () => { while (m.waiting().length && looks < 200) { looks += 1; await m.next(m.waiting()[0]); } });
    assert.equal(looks, 120);
    assert.match(d.q('[data-novie-failed="silent"]').textContent, /no answer has come for over an hour/);
    assert.doesNotMatch(d.q('.nt').textContent, /restarting|again/i);
    // It comes after all.
    m.she.messages.push(line('m_2', 'novie', 'Late.'));
    await d.act(async () => { await tab.open(); });
    assert.deepEqual(texts(tab), ['him Hello', 'novie Late.']);
  });
});

test('the line to her broke: the history is looked at first, and only when nothing comes may he ask again', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    let m = madeUp(), tab = new NovieTab('u1', m.deps);
    await tab.open();
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'I had it.')];
    m.asked.length = 0;
    await ends(m, tab, 'away');
    assert.deepEqual([m.asked.map((a) => a.p.split('?')[0]), texts(tab), m.waiting()], [['/send', '/status', '/history'], ['him Hello', 'novie I had it.'], []]);
    // What she had said so far is in the history too: that is not the answer, and it is there once.
    m = madeUp(); tab = new NovieTab('u1', m.deps);
    await tab.open();
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'Half')];
    await ends(m, tab, 'away');
    assert.deepEqual([texts(tab), m.waiting()], [['him Hello', 'novie Half away'], [2000]]);
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    m.she.messages = [line('m_1', 'him', 'Hello')];
    await d.act(async () => { await ends(m, tab, 'away'); });
    const waits = [];
    while (m.waiting().length && waits.length < 50) {
      assert.match(d.q('[data-novie-failed]').textContent, /may still be answering/);
      assert.doesNotMatch(d.q('.nt').textContent, /ask her again/i);
      waits.push(m.waiting()[0]);
      await d.act(async () => { await m.next(waits.at(-1)); });
    }
    assert.deepEqual(waits, [2000, 5000, 10000, ...Array(8).fill(30000)]);
    assert.match(d.q('[data-novie-failed="gone"]').textContent, /no answer came\. You can ask her again/);
    assert.deepEqual(texts(tab), ['him Hello', 'novie Half gone']);
  });
});

test('her step limit: her summary is her answer, not a fault, and nothing offers to send again', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    await d.act(async () => { await ends(m, tab, 'limit', 'I got to March and stopped there.'); });
    assert.deepEqual(texts(tab), ['him Hello', 'novie I got to March and stopped there.']);
    assert.equal(d.q('[data-novie-said]').dataset.novieSaid, 'completed');
    assert.equal(d.q('[data-novie-failed], .nt-her [role="alert"]'), null);
    assert.doesNotMatch(d.q('.nt').textContent, /again|wrong/i);
    assert.deepEqual([tab.snapshot().draft, tab.snapshot().note, tab.snapshot().mood, m.waiting()], ['', null, 'awake', []]);
    // Without a word of hers it is only where she stopped.
    await d.act(async () => { await ends(m, tab, 'limit', ''); });
    assert.deepEqual(d.qa('[data-novie-said]').at(-1).dataset.novieSaid, 'stopped');
    assert.doesNotMatch(d.q('.nt').textContent, /again|wrong/i);
  });
});

test('every reason has its words and they stay; no reason, a new one, and events this page does not know break nothing', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    m.she.messages = [line('m_1', 'him', 'Hello')];
    for (const [code, words] of [['model', /Her model gave out/], ['too_long', /longer than three hours/], ['door', /Something went wrong/], ['failed', /Something went wrong/], [undefined, /Something went wrong/], [null, /Something went wrong/], ['moonstruck', /Something went wrong/]]) {
      await d.act(async () => { await ends(m, tab, code); });
      const all = d.qa('[data-novie-failed]');
      assert.match(all.at(-1).textContent, words, String(code));
      assert.match(all.at(-1).textContent, /again/);
      assert.deepEqual(m.waiting(), [], String(code));
    }
    m.she.messages = [line('m_1', 'him', 'Hello')];
    await d.act(async () => { await tab.open(); await tick(); });
    assert.ok(d.q('[data-novie-failed]'), 'also after the page has looked again');
  });
  await withDom(server, {}, async (d) => {
    const m = madeUp(), tab = new (await load(d))('u1', m.deps);
    await tab.open();
    tab.type('Hello');
    const done = tab.send();
    await tick();
    const step = { event: 'step', step: 's_1', kind: 'terminal', title: 'Running a command', detail: 'ls photos', since: Date.now(), state: 'started' };
    m.say({ event: 'accepted', run: 'r_1' }, step, { event: 'moonrise', colour: 'green' }, { event: 'text', add: 'Hi.' }, { ...step, state: 'done' });
    await tick();
    assert.equal(tab.snapshot().live.text, 'Hi.');
    m.say({ event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Hi.', cut: false, pictures: 0, steps: 1, seconds: 4 }, { event: 'end' });
    m.cut(); await done;
    assert.deepEqual([texts(tab), m.waiting()], [['him Hello', 'novie Hi.'], []]);
  });
});

test('asleep: before she has started it is kept for her, in the middle of an answer she goes on afterwards', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const { tab } = await page(d, m);
    const until = new Date(Date.now() + 1800000).toISOString();
    tab.type('Hello');
    await d.act(async () => { void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }, { event: 'asleep', until }); await tick(); });
    assert.match(d.q('[data-novie-kept]').textContent, /asleep.*find this at/i);
    await d.act(async () => { m.say({ event: 'text', add: 'Let me think.' }); await tick(); });
    assert.equal(d.q('.nt-doing'), null);
    await d.act(async () => { m.say({ event: 'asleep', until }); await tick(); });
    assert.match(d.q('.nt-doing').textContent, /^Asleep until \d+:\d\d.*\. She goes on then\.$/);
    assert.match(d.q('[data-novie-live]').textContent, /Let me think/, 'what she had said stays');
  });
});

test('nothing asks and nothing reads on after a sign-out, whatever the page was waiting for', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    const states = {
      'her answer runs elsewhere': (m) => { m.she.runs = ['r_1']; },
      'she sleeps': (m) => { m.she.novie = 'asleep'; m.she.wakes = soon(); },
      'she is not there': (m) => { m.she.novie = 'away'; },
      'no connection': (m) => { m.she.down = true; },
      'her answer is being read': async (m, tab) => { await tab.open(); tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); },
      'more of his messages wait': async (m, tab) => { await tab.open(); for (const [n, text] of ['Hello', 'Hello again'].entries()) { tab.type(text); void tab.send(); await tick(); m.say({ event: 'accepted', run: `r_${n}` }); await tick(); } },
      'a hint of his is with her': async (m, tab) => { m.she.steer = true; m.she.added = []; await tab.open(); tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); tab.type('Hello, look left'); void tab.tellNow(); await tick(); m.on(2).cut(); m.she.down = true; await tick(20); m.on(1).cut(); await tick(20); m.she.down = false; m.she.runs = ['r_1']; m.she.added = [{ run: 'r_1', message_id: 'id-2', since: Date.now(), at: 'step', text: 'Hello, look left', cut: false }]; await tab.open(); },
      'a hint of his is on its own line with her': async (m, tab) => { m.she.steer = true; await tab.open(); tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); tab.type('Hello, look left'); void tab.tellNow(); await tick(); m.on(2).say({ event: 'added', run: 'r_1', at: 'step' }); },
      'she keeps his message': async (m, tab) => { await tab.open(); await ends(m, tab, 'kept'); },
      'she may still answer': async (m, tab) => { await tab.open(); await ends(m, tab, 'away'); },
      'the line broke in mid-answer': async (m, tab) => { await tab.open(); tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); m.she.down = true; m.cut(); },
    };
    for (const [what, set] of Object.entries(states)) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps);
      await set(m, tab);
      await tick();
      if (!/answer$|read$|message$|wait$|her$/.test(what)) await tab.open();
      await tick();
      assert.equal(m.waiting().length, /wait$|with her$/.test(what) ? 2 : 1, `${what}: one wait for each line, or one for the next asking`);
      tab.close();
      await tick();
      const before = m.asked.length;
      assert.deepEqual(m.waiting(), [], `${what}: a wait goes on`);
      assert.doesNotMatch(inspect(tab, { depth: 9 }), /Hello|Half/, `${what}: his words are still in memory`);
      m.she.down = false;
      for (const w of [...m.waits]) await w.fn(); // even one that could not be called off
      await tab.open(); tab.type('x'); await tab.send(); await tab.unlock(); await tab.stop(); await tab.loadOlder();
      await tick();
      assert.deepEqual([m.asked.length - before, m.waiting(), tab.snapshot().at, tab.snapshot().lines], [0, [], 'checking', []], what);
    }
    // A question that is on its way when he signs out: its answer starts nothing.
    let m = madeUp(), tab = new NovieTab('u1', m.deps);
    const slow = held(() => status({ runs: ['r_1'] }));
    m.she.answer['/status'] = slow.answer;
    const opening = tab.open();
    await tick();
    tab.close(); slow.go(); await opening; await tick();
    assert.deepEqual([m.asked.length, m.waiting()], [1, []]);
    // And nobody is asked for a finger any more.
    m = madeUp(); m.she.unlocked = false; tab = new NovieTab('u1', m.deps);
    await tab.open();
    const begin = held(() => new Response(JSON.stringify({ challenge_id: 'c_1', options: {} }), { status: 200 }));
    m.she.answer['/unlock begin'] = begin.answer;
    const unlocking = tab.unlock();
    await tick();
    tab.close(); begin.go(); await unlocking;
    assert.deepEqual([m.touches, m.asked.length], [[], 2]);
    // Nor for "Allow once".
    m = madeUp(); Object.assign(m.she, { runs: ['r_1'], approval: card() }); tab = new NovieTab('u1', m.deps);
    await tab.open();
    const once = held(() => new Response(JSON.stringify({ challenge_id: 'c_2', options: {} }), { status: 200 }));
    m.she.answer['/approval begin'] = once.answer;
    const allowing = tab.allow();
    await tick();
    const asked = m.asked.length;
    tab.close(); once.go(); await allowing;
    assert.deepEqual([m.touches, m.asked.length], [[], asked]);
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

test('an answer to another question, or another answer than he pressed, is not told as his', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const [press, other] of [['allow', 'deny'], ['deny', 'once']]) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps);
      Object.assign(m.she, { runs: ['r_1'], approval: card() });
      await tab.open();
      m.she.answer['/approval answer'] = () => new Response(JSON.stringify({ choice: other }), { status: 200 });
      await tab[press]();
      assert.deepEqual([tab.snapshot().card?.request, tab.snapshot().cardWhy, tab.snapshot().lines], ['a_1', 'door_failed', []], press);
    }
    // In her stream: the end of another question leaves his where it is.
    const m = madeUp(), tab = new NovieTab('u1', m.deps);
    await tab.open();
    tab.type('Hello'); void tab.send(); await tick();
    m.say({ event: 'accepted', run: 'r_1' }, { event: 'approval', ...card() }, { event: 'approval_over', request: 'a_9', result: 'once' });
    await tick();
    assert.equal(tab.snapshot().card?.request, 'a_1');
    assert.equal(tab.snapshot().lines.filter((l) => l.kind === 'answered').length, 0, 'and says nothing of one he never saw');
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

test('scrolled up: a line says that there is something new, and a question of hers says so and stays until he has seen it', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = Array.from({ length: 30 }, (_, i) => line(`m_${i}`, i % 2 ? 'novie' : 'him', `Line ${i}`));
    const { tab } = await page(d, m);
    // jsdom has no layout: a page of 3000 in a window of 600, her question at 2600.
    const el = d.q('.nt-scroll');
    let top = 2400, tall = 3000;
    const went = [];
    Object.defineProperties(el, { scrollHeight: { get: () => tall }, clientHeight: { get: () => 600 }, scrollTop: { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, tall - 600)); went.push(top); } } });
    el.scrollTo = ({ top: to }) => { el.scrollTop = to; };
    const rect = d.w.HTMLElement.prototype.getBoundingClientRect;
    d.w.HTMLElement.prototype.getBoundingClientRect = function box() { const at = this === el ? [0, 600] : this.hasAttribute('data-novie-ask') ? [2600 - top, 2950 - top] : [0, 0]; return { top: at[0], bottom: at[1], left: 0, right: 0, width: 0, height: at[1] - at[0] }; };
    Object.defineProperty(d.w.HTMLElement.prototype, 'offsetTop', { configurable: true, get() { return this.hasAttribute('data-novie-ask') ? 2600 : 0; } });
    const scrollTo = (y) => d.act(async () => { el.scrollTop = y; el.dispatchEvent(new d.w.Event('scroll')); });
    const pill = () => d.q('[data-novie-below]');
    try {
      await scrollTo(2400);
      assert.equal(pill(), null, 'at the end there is nothing to say');
      await scrollTo(500);
      await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
      assert.equal(top, 2400, 'what he sends takes him to the end');
      top = 100; // and he goes up again; the browser says so a moment later
      await d.act(async () => { m.say({ event: 'tool', name: 'memory', state: 'started' }); await tick(); });
      assert.equal(top, 100, 'nothing she does before her first word takes him back');
      await scrollTo(100);
      assert.equal(pill(), null, 'nothing new yet');
      await d.act(async () => { m.say({ event: 'text', add: 'One ' }); await tick(); });
      assert.deepEqual([pill().dataset.novieBelow, pill().textContent.trim(), top], ['new', 'New from Novie', 100], 'and he is not pulled down');
      await d.act(async () => { m.say({ event: 'approval', ...card() }); await tick(); });
      assert.equal(pill().dataset.novieBelow, 'question');
      assert.match(pill().textContent, /question/);
      await scrollTo(1000);
      assert.equal(pill().dataset.novieBelow, 'question', 'it stays');
      await d.act(async () => { m.say({ event: 'text', add: 'two ' }); await tick(); });
      assert.equal(pill().dataset.novieBelow, 'question', 'whatever else comes');
      await d.click(pill());
      await d.act(async () => { el.dispatchEvent(new d.w.Event('scroll')); });
      assert.deepEqual([pill(), top], [null, 2400], 'there it is');
      // Reading its end, he is not taken back to its beginning by the next word.
      went.length = 0; tall = 3600;
      await scrollTo(3000);
      went.length = 0;
      await d.act(async () => { m.say({ event: 'aside', text: 'Hm.' }); await tick(); });
      assert.deepEqual(went, []);
    } finally { d.w.HTMLElement.prototype.getBoundingClientRect = rect; delete d.w.HTMLElement.prototype.offsetTop; }
  });
});

/** jsdom has no layout. Here every line of the talk is as high as `high` says (100), below the button for earlier ones (50), in a window of 600. A short talk stands at the bottom. */
function layout(d, high = () => 100) {
  const el = d.q('.nt-scroll'), proto = d.w.HTMLElement.prototype, rect = proto.getBoundingClientRect;
  const lines = () => [...el.querySelectorAll('[data-line]')], from = () => Math.max(el.querySelector('.nt-older') ? 50 : 0, 600 - lines().reduce((n, l) => n + high(l), 0));
  const tall = () => lines().reduce((n, l) => n + high(l), from());
  let top = 0, view = 600;
  Object.defineProperties(el, { scrollHeight: { get: () => Math.max(view, tall()) }, clientHeight: { get: () => view }, scrollTop: { get: () => Math.min(top, el.scrollHeight - view), set: (v) => { top = Math.max(0, Math.min(v, el.scrollHeight - view)); } } });
  proto.getBoundingClientRect = function box() {
    const line = this.closest?.('[data-line]'), all = lines();
    if (this === el || !line) return { top: 0, bottom: this === el ? view : 0, left: 0, right: 0, width: 0, height: this === el ? view : 0 };
    const at = all.slice(0, all.indexOf(line)).reduce((n, l) => n + high(l), from()) - el.scrollTop;
    return { top: at, bottom: at + high(line), left: 0, right: 0, width: 300, height: high(line) };
  };
  return { el, room: (px) => { view = px; }, scrollTo: (y) => d.act(async () => { el.scrollTop = y; el.dispatchEvent(new d.w.Event('scroll')); }), seen: (text) => lines().find((l) => l.textContent.trim() === text)?.getBoundingClientRect().top, undo: () => { proto.getBoundingClientRect = rect; } };
}
const many = (from, to, at = (i) => new Date(Date.UTC(2026, 11, 20, 12, 0, i)).toISOString()) => Array.from({ length: to - from }, (_, i) => ({ ...line(`m_${from + i}`, (from + i) % 2 ? 'novie' : 'him', `Line ${from + i}`), at: at(from + i) }));
const pages = (m, more) => { for (const [mark, messages, older] of more) m.she.answer[`/history?limit=50&before=${mark}`] = () => new Response(JSON.stringify({ messages, older }), { status: 200 }); };

test('"Show earlier messages": what he reads stays exactly where it is, also when something above is ready late, and nothing is left over for later', async () => {
  const kept = global.ResizeObserver, watching = [];
  for (const start of [0, 20, 700]) await withDom(server, {}, async (d) => {
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() { watching.splice(watching.indexOf(this), 1); } };
    const m = madeUp(), grown = new Set();
    Object.assign(m.she, { messages: many(100, 150), older: 'p_100' });
    const { tab } = await page(d, m), box = layout(d, (l) => (grown.has(l.textContent.trim()) ? 340 : 100));
    try {
      await box.scrollTo(start);
      const text = `Line ${100 + Math.floor(Math.max(0, start - 50) / 100)}`, was = box.seen(text);
      // The first try finds nobody: nothing of it is left to move the page later.
      m.she.answer['/history?limit=50&before=p_100'] = () => refuse('away', 503);
      await d.click(d.q('.nt-older')); await d.act(async () => { await tick(); });
      assert.equal(box.seen(text), was);
      pages(m, [['p_100', many(50, 100), 'p_50']]);
      await d.click(d.q('.nt-older')); await d.act(async () => { await tick(); });
      assert.deepEqual([tab.snapshot().lines.length, box.seen(text)], [100, was], `from ${start}`);
      // A picture above him is there late, and a long text gets shorter.
      grown.add('Line 60'); grown.add('Line 70');
      await d.act(async () => { for (const w of [...watching]) w.fn([]); });
      assert.equal(box.seen(text), was, 'late');
      grown.delete('Line 70');
      await d.act(async () => { for (const w of [...watching]) w.fn([]); });
      assert.equal(box.seen(text), was, 'and less again');
      // Her answer comes while he reads: nothing moves.
      await d.act(async () => { m.she.messages = [...many(100, 150), line('m_150', 'novie', 'New')]; await tab.open(); await tick(); });
      assert.deepEqual([box.seen(text), tab.snapshot().lines.at(-1).text], [was, 'New']);
      // He scrolls, and the browser hasn't said so yet: he stays where he has gone.
      box.el.scrollTop += 130;
      await d.act(async () => { tab.type('x'); await tick(); });
      assert.equal(box.seen(text), was - 130);
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); watching.length = 0; global.ResizeObserver = kept; }
  });
});

test('a short talk with earlier messages: its lines stay at the bottom, and he is still at the end', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { messages: many(147, 150), older: 'p_147' });
    const { tab } = await page(d, m), box = layout(d);
    try {
      await box.scrollTo(0);
      pages(m, [['p_147', many(97, 147), null]]);
      const was = box.seen('Line 147');
      await d.click(d.q('.nt-older')); await d.act(async () => { await tick(); });
      assert.deepEqual([was, box.seen('Line 147')], [300, 300]);
      m.she.messages = [...many(147, 150), line('m_150', 'novie', 'New')];
      await d.act(async () => { await tab.open(); await tick(); });
      assert.equal(box.seen('New'), 500, 'and what is new is in view');
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); }
  });
});

test('the keyboard of a phone takes room, and no resize of the window says so: the end of the talk stays in view, and further up he stays where he reads', async () => {
  const kept = global.ResizeObserver, watching = [];
  for (const asks of [false, true]) await withDom(server, {}, async (d) => {
    watching.length = 0;
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() {} };
    const m = madeUp();
    Object.assign(m.she, { messages: many(100, 150), ...(asks ? { runs: ['r_1'], novie: 'answering', approval: card() } : {}) });
    const { tab } = await page(d, m), box = layout(d);
    const room = (px) => d.act(async () => { box.room(px); for (const w of [...watching]) w.fn([]); });
    const below = () => box.el.scrollHeight - box.el.scrollTop - box.el.clientHeight;
    try {
      await room(600);
      await box.scrollTo(99999);
      for (const px of [280, 240, 600]) { await room(px); assert.equal(below(), 0, `${asks ? 'with her question, ' : ''}room for ${px}`); }
      await box.scrollTo(1000);
      const was = box.seen('Line 110');
      for (const px of [280, 600]) { await room(px); assert.equal(box.seen('Line 110'), was, `further up, room for ${px}`); }
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); global.ResizeObserver = kept; }
  });
});

test('at the end he stays at the end when something is ready late, and what he opens himself there moves nothing', async () => {
  const kept = global.ResizeObserver, watching = [];
  await withDom(server, {}, async (d) => {
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() {} };
    const m = madeUp(), grown = new Set();
    m.she.messages = many(100, 150);
    const { tab } = await page(d, m), box = layout(d, (l) => (grown.has(l.textContent.trim()) ? 340 : 100));
    const late = () => d.act(async () => { for (const w of [...watching]) w.fn([]); });
    try {
      await box.scrollTo(99999);
      grown.add('Line 148'); await late();
      assert.equal(box.el.scrollTop, box.el.scrollHeight - 600);
      let at = box.el.scrollTop;
      box.el.dispatchEvent(new d.w.Event('pointerdown', { bubbles: true })); // only scrolling
      grown.add('Line 147'); await late();
      assert.equal(box.el.scrollTop, box.el.scrollHeight - 600);
      box.el.append(d.w.document.createElement('button'));
      box.el.lastElementChild.dispatchEvent(new d.w.Event('pointerdown', { bubbles: true }));
      at = box.el.scrollTop;
      grown.add('Line 149'); await late();
      assert.equal(box.el.scrollTop, at, 'opened by him');
      box.el.lastElementChild.remove();
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); global.ResizeObserver = kept; }
  });
});

test('back in the app: earlier messages he has loaded are still there, and what is new comes after them, without a hole', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), m = madeUp(), tab = new NovieTab('u1', m.deps);
    const numbers = () => tab.snapshot().lines.map((l) => Number(l.text.slice(5)));
    const row = (from, to) => Array.from({ length: to - from }, (_, i) => from + i);
    Object.assign(m.she, { messages: many(100, 150), older: 'p_100' });
    pages(m, [['p_100', many(50, 100), 'p_50'], ['p_50', many(0, 50), null]]);
    await tab.open();
    await tab.loadOlder();
    Object.assign(m.she, { messages: many(103, 153), older: 'p_103' });
    await tab.open();
    assert.deepEqual([numbers(), tab.snapshot().older], [row(50, 153), 'p_50'], 'three new ones');
    // More than one page of new ones: what is between is fetched.
    Object.assign(m.she, { messages: many(230, 280), older: 'p_230' });
    pages(m, [['p_230', many(180, 230), 'p_180'], ['p_180', many(130, 180), 'p_130']]);
    await tab.open();
    assert.deepEqual([numbers(), tab.snapshot().older], [row(50, 280), 'p_50']);
    await tab.loadOlder();
    assert.deepEqual([numbers(), tab.snapshot().older], [row(0, 280), null]);
    // All of them loaded: still nothing above.
    await tab.open();
    assert.deepEqual([numbers().length, tab.snapshot().older], [280, null]);
    // The names of her door are new after its restart: the same message is still the same.
    m.she.messages = many(235, 285).map((x) => ({ ...x, message: `new_${x.message}` })); m.she.older = 'p_235';
    await tab.open();
    assert.deepEqual(numbers(), row(0, 285));
    // So much more that a few pages don't reach: the newest, and never a hole that looks like none.
    Object.assign(m.she, { messages: many(950, 1000), older: 'p_950' });
    pages(m, [950, 900, 850, 800, 750].map((n) => [`p_${n}`, many(n - 50, n), `p_${n - 50}`]));
    await tab.open();
    assert.deepEqual([numbers().at(0), numbers().at(-1), tab.snapshot().older], [750, 999, 'p_750']);
    assert.deepEqual(numbers(), row(750, 1000));
    // Locked and opened again: only the newest page, and the way to earlier ones is there.
    m.she.unlocked = false; await tab.open();
    m.she.unlocked = true; await tab.open();
    assert.deepEqual([numbers(), tab.snapshot().older], [row(950, 1000), 'p_950']);
    tab.close();
    assert.doesNotMatch(inspect(tab, { depth: 6 }), /Line 9/);
  });
});

/** Her door with marks that die with it: `restart` forgets them. The history is a list the test can add to. */
function forgetful(m, all) {
  const marks = new Map(), her = { all, asked: [], hold: null };
  const answer = (limit, before) => {
    her.asked.push(before ?? 'newest');
    if (before && !marks.has(before)) return refuse('not_found');
    const end = before ? marks.get(before) : her.all.length, start = Math.max(0, end - limit);
    let older = null;
    if (start > 0) { older = `mark_${marks.size}_${start}_${her.asked.length}`; marks.set(older, start); }
    return new Response(JSON.stringify({ messages: her.all.slice(start, end), older }), { status: 200 });
  };
  const fetch = m.deps.fetch;
  m.deps.fetch = async (url, init) => {
    const [path, query] = url.split('?');
    if (!path.endsWith('/history')) return fetch(url, init);
    const q = new URLSearchParams(query), said = answer(Number(q.get('limit')), q.get('before'));
    return her.hold && q.get('before') ? her.hold(said) : said;
  };
  her.restart = () => marks.clear();
  return her;
}

test('her door starts again: "Show earlier messages" stays and works, whatever he has loaded before', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), row = (from, to) => Array.from({ length: to - from }, (_, i) => from + i);
    for (const loaded of [0, 1, 3]) for (const renamed of [false, true]) {
      const m = madeUp(), her = forgetful(m, many(0, 400)), tab = new NovieTab('u1', m.deps), what = `${loaded} loaded before${renamed ? ', other ids' : ''}`;
      const numbers = () => tab.snapshot().lines.map((l) => Number(l.text.slice(5)));
      await tab.open();
      for (let i = 0; i < loaded; i += 1) await tab.loadOlder();
      const from = 350 - loaded * 50;
      her.restart();
      her.all = [...her.all, ...many(400, 401)].map((x) => (renamed ? { ...x, message: `new_${x.message}` } : x));
      await tab.open();
      assert.deepEqual([numbers(), !!tab.snapshot().older], [row(from, 401), true], `${what}: back in the app`);
      await tab.loadOlder();
      const now = numbers();
      assert.ok(now[0] < from, `${what}: it loads`);
      assert.deepEqual([now, !!tab.snapshot().older, tab.snapshot().note], [row(now[0], 401), now[0] > 0, null], `${what}: without a hole`);
      for (let i = 0; i < 9 && tab.snapshot().older; i += 1) await tab.loadOlder();
      assert.deepEqual([numbers(), tab.snapshot().older], [row(0, 401), null], `${what}: down to the first one`);
      tab.close();
    }
    // The earliest one on the page is not in the history any more: the newest, with a way that works.
    const m = madeUp(), her = forgetful(m, many(0, 200)), tab = new NovieTab('u1', m.deps);
    await tab.open(); await tab.loadOlder();
    her.restart(); her.all = many(500, 700);
    await tab.loadOlder(); await tick();
    assert.deepEqual([tab.snapshot().lines.map((l) => Number(l.text.slice(5))), !!tab.snapshot().older], [row(650, 700), true]);
    await tab.loadOlder();
    assert.equal(tab.snapshot().lines.length, 100);
    tab.close();
  });
});

test('a fetch that is overtaken changes nothing: never a hole between what he has loaded and what is new', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const how of ['it fails', 'it comes late', 'it fails, and nothing overtakes it']) {
      const m = madeUp(), her = forgetful(m, many(0, 200)), tab = new NovieTab('u1', m.deps);
      const numbers = () => tab.snapshot().lines.filter((l) => /^Line/.test(l.text)).map((l) => Number(l.text.slice(5)));
      const whole = (list) => list.every((n, i) => !i || n === list[i - 1] + 1);
      await tab.open(); await tab.loadOlder();
      assert.deepEqual([numbers()[0], numbers().length], [100, 100]);
      // Much has been said meanwhile. The page between is on its way when he sends something.
      her.all = many(0, 330);
      let let_go;
      her.hold = (said) => new Promise((good, bad) => { let_go = () => (/fails/.test(how) ? bad(new TypeError('Failed to fetch')) : good(said)); });
      const back = tab.open(); await tick();
      if (!/nothing overtakes/.test(how)) { tab.type('Hello'); void tab.send(); await tick(); }
      her.hold = null;
      let_go(); await back; await tick();
      assert.ok(whole(numbers()), how);
      assert.equal(numbers()[0], 100, `${how}: what he has loaded is there`);
      if (!/nothing overtakes/.test(how)) { m.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Hi.', cut: false, pictures: 0 }, { event: 'end' }); m.cut(); await tick(20); }
      // One more comes, and he returns.
      her.all = many(0, 331);
      await tab.open(); await tick();
      assert.deepEqual([numbers()[0], numbers().at(-1), whole(numbers())], [100, 330, true], how);
      await tab.loadOlder();
      assert.deepEqual([numbers()[0], whole(numbers())], [50, true], `${how}: and the earlier ones belong there`);
      tab.close();
    }
    // He presses for earlier ones, and before they come the page has started again at the newest: they are not put in front of those.
    const m = madeUp(), her = forgetful(m, many(0, 200)), tab = new NovieTab('u1', m.deps);
    await tab.open();
    let come;
    her.hold = (said) => new Promise((good) => { come = () => good(said); });
    const older = tab.loadOlder(); await tick();
    her.hold = null; her.all = many(0, 900);
    await tab.open(); await tick();
    come(); await older;
    assert.deepEqual([tab.snapshot().lines.length, tab.snapshot().lines[0].text, !!tab.snapshot().older], [50, 'Line 850', true]);
    // He comes back meanwhile, and nothing new was said: then his press still counts.
    her.hold = (said) => new Promise((good) => { come = () => good(said); });
    const again = tab.loadOlder(); await tick();
    her.hold = null;
    await tab.open(); await tick();
    come(); await again;
    assert.deepEqual([tab.snapshot().lines.length, tab.snapshot().lines[0].text], [100, 'Line 800']);
    tab.close();
  });
});

test('scrolled up when the line breaks: found again, his message has another number, and he stays where he is', async () => {
  for (const words of [true, false]) await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = Array.from({ length: 30 }, (_, i) => line(`m_${i}`, i % 2 ? 'novie' : 'him', `Line ${i}`));
    const { tab } = await page(d, m);
    const el = d.q('.nt-scroll');
    let top = 100;
    Object.defineProperties(el, { scrollHeight: { get: () => 3000 }, clientHeight: { get: () => 600 }, scrollTop: { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, 2400)); } } });
    const scrollTo = (y) => d.act(async () => { el.scrollTop = y; el.dispatchEvent(new d.w.Event('scroll')); });
    await scrollTo(100);
    await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }, ...(words ? [{ event: 'text', add: 'One ' }] : [])); await tick(); });
    assert.equal(top, 2400, 'what he sends takes him to the end');
    await scrollTo(100);
    m.she.runs = ['r_1'];
    m.she.messages = [...m.she.messages, line('m_30', 'him', 'Hello')];
    await d.act(async () => { m.cut(); await tick(30); });
    assert.deepEqual([tab.snapshot().live.run, tab.snapshot().lines.at(-1).id, top], ['r_1', 'm_30', 100]);
  });
});

test('what has been said is drawn once, not again for each letter he types or each piece of her answer', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'Hi.')];
    const { tab } = await page(d, m);
    let read = 0;
    for (const l of tab.snapshot().lines) { const { text } = l; Object.defineProperty(l, 'text', { get() { read += 1; return text; } }); }
    await d.setValue(d.q('[data-novie-box]'), 'a');
    await d.setValue(d.q('[data-novie-box]'), 'ab');
    await d.act(async () => { void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'One' }); await tick(); });
    assert.match(d.q('[data-novie-live]').textContent, /One/);
    assert.equal(read, 0);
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

test('he has scrolled up and sends one that waits: he stays where he is, and sees it above the box', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = Array.from({ length: 30 }, (_, i) => line(`m_${i}`, i % 2 ? 'novie' : 'him', `Line ${i}`));
    const { tab } = await page(d, m);
    const el = d.q('.nt-scroll');
    let top = 100, view = 600;
    Object.defineProperties(el, { scrollHeight: { get: () => 3000 }, clientHeight: { get: () => view }, scrollTop: { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, 3000 - view)); } } });
    await d.act(async () => { tab.type('One'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); });
    assert.equal(top, 2400);
    await d.act(async () => { el.scrollTop = 100; el.dispatchEvent(new d.w.Event('scroll')); });
    await d.act(async () => { tab.type('Two'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_2' }); await tick(); });
    assert.deepEqual([top, d.qa('[data-novie-waits]').length], [100, 1]);
    // At the end he stays at the end, also when the list takes room from the talk.
    await d.act(async () => { el.scrollTop = 2400; el.dispatchEvent(new d.w.Event('scroll')); view = 550; });
    await d.act(async () => { tab.type('Three'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_3' }); await tick(); });
    assert.equal(top, 2450);
    await d.act(async () => { tab.close(); });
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
    assert.match(d.q('[data-novie-hello]').textContent, /Hello, Someone\.This is your talk with Novie\. Nothing has been said here yet\./);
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
  function Inside() { at.session = useSession(); return at.elsewhere ? d.React.createElement('p', { 'data-elsewhere': '' }) : d.React.createElement(NovieChat); }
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
      const asked = () => d.requests.filter((r) => r.url.startsWith('/api/novie-tab')).length, before = asked();
      await d.act(async () => { d.w.dispatchEvent(new d.w.Event('online')); d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); await tick(); });
      assert.equal(asked(), before, `${how}: the page still asks`);
      assert.ok(!JSON.stringify(tab.snapshot()).includes(WORD), `${how}: her words are still in memory`);
      assert.notEqual(novieTabOf('u1'), tab, `${how}: the old chat comes back`);
      (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams(); // the next way starts afresh
    });
  }
});

test('Send after his session has run out: the message is in the box again once he is signed in, for him only and written down nowhere', async () => {
  const text = `My ${WORD}`;
  const other = { ...me, id: 'u2', username: 'another', displayName: 'Another' };
  for (const [how, who, want] of [['the same person', me, text], ['somebody else', other, ''], ['after a sign-out', me, '']]) {
    const she = { gone: true, sent: [], answer(p, body) {
      if (p === '/status') return { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null };
      if (p.startsWith('/history')) return { messages: [], older: null };
      she.sent.push(body);
      return she.gone ? new Response('{}', { status: 401 }) : refuse('away', 503);
    } };
    const base = accountServer(she);
    let signedIn = me;
    await withDom(server, { hash: '#/agents', handler: (p, method, body) => (p === '/api/auth/login/password' ? { user: signedIn } : base(p, method, body)) }, async (d) => {
      const at = await account(d, she);
      const again = async () => {
        await d.waitFor(() => d.q('[data-out]'), { what: 'the sign-in page' });
        assert.ok(!d.q('#root').innerHTML.includes(WORD));
        const stored = [d.w.localStorage, d.w.sessionStorage].flatMap((s) => Array.from({ length: s.length }, (_, i) => `${s.key(i)}=${s.getItem(s.key(i))}`));
        assert.ok(![...stored, d.w.document.cookie, d.w.location.href].some((x) => x.includes(WORD)), JSON.stringify(stored));
        await d.act(async () => { await at.signIn.onSubmit('someone', 'made-up-password'); });
        await d.waitFor(() => d.q('[data-novie-box]'), { what: 'her page again' });
      };
      await d.setValue(d.q('[data-novie-box]'), text);
      await d.click(d.q('[data-novie-send]'));
      signedIn = who;
      if (how === 'after a sign-out') {
        await again();
        assert.equal(d.q('[data-novie-box]').value, text);
        await d.act(async () => { await at.session.signOut(); });
      }
      await again();
      assert.equal(d.q('[data-novie-box]').value, want, how);
      if (!want) return;
      she.gone = false;
      await d.click(d.q('[data-novie-send]'));
      await d.waitFor(() => she.sent.length === 2, { what: 'the message' });
      assert.deepEqual(she.sent[1], she.sent[0], 'under the same number, so it can never be said twice');
    });
    (await server.ssrLoadModule('/src/v2/data/streaming-state.ts')).clearChatStreams();
  }
});

test('words left by a session that ran out go with the next sign-out, also when he never opened her page in between', async () => {
  const she = { gone: false, answer(p) {
    if (p === '/status') return { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null };
    return { messages: [], older: null };
  } };
  await withDom(server, { hash: '#/agents', handler: accountServer(she) }, async (d) => {
    const at = await account(d, she);
    const signIn = async (what) => {
      await d.waitFor(() => d.q('[data-out]'), { what: 'the sign-in page' });
      await d.act(async () => { await at.signIn.onSubmit('someone', 'made-up-password'); });
      await d.waitFor(() => d.q(what), { what });
    };
    await d.setValue(d.q('[data-novie-box]'), `My ${WORD}`);
    await d.act(async () => { d.w.dispatchEvent(new d.w.Event('noevia:unauthorized')); await tick(); });
    at.elsewhere = true;
    await signIn('[data-elsewhere]');
    await d.act(async () => { await at.session.signOut(); });
    at.elsewhere = false;
    await signIn('[data-novie-box]');
    assert.equal(d.q('[data-novie-box]').value, '');
  });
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
