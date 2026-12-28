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
function madeUp(more = false) {
  if (!more) for (const k of Object.keys(global.localStorage ?? {})) if (k.startsWith('noevia.v2.novieTab.draft:')) global.localStorage.removeItem(k); // a new made-up server is a new start, unless it is another tab of his
  // Every message has a line of its own; `say` speaks on the newest one, `on(n)` on the nth.
  const lines = [];
  const she = { unlocked: true, novie: 'awake', wakes: null, runs: [], waiting: null, doing: undefined, steer: undefined, added: undefined, approval: null, messages: [], older: null, send: null, answer: {}, down: false };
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
      if (p === '/status') return ok(she.unlocked ? { unlocked: true, until: soon(), novie: she.novie, wakes: she.wakes, runs: she.runs, waiting: she.waiting, doing: she.doing, steer: she.steer, added: she.added, approval: she.approval, ...(she.began === undefined ? {} : { began: she.began, chat: she.chat }) } : { unlocked: false });
      if (p.startsWith('/history')) return she.unlocked ? ok({ messages: she.messages, older: she.older }) : refuse('locked', 423);
      if (p === '/unlock') { if (body.step === 'begin') return ok({ challenge_id: 'c_1', options: { for: 'unlock' } }); she.unlocked = true; return ok({ until: soon() }); }
      if (p === '/approval') return ok(body.step === 'begin' ? { challenge_id: 'c_2', options: { for: 'once' } } : { choice: body.choice });
      if (p === '/stop') return ok({ stopping: true });
      if (p === '/seen') { if (she.began && she.began.mark <= body.mark) she.began = { ...she.began, seen: true }; return ok({ mark: body.mark }); }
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
    tab: () => 't1',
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
    assert.equal(d.q('[data-novie-waits-line] .nt-waits-full').textContent, '2 messages wait', 'the line for a low view counts them too');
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
    // An ordinary message is no hint. Until she has it, it is kept with his draft and nowhere else; then it is on the device no more.
    const plain = await busy(NovieTab), where = () => Array.from({ length: d.w.localStorage.length }, (_, i) => d.w.localStorage.key(i)).filter((k) => /Two|"One/.test(d.w.localStorage.getItem(k)));
    plain.tab.type('Two'); void plain.tab.send(); await tick();
    assert.deepEqual([where(), stored()], [['noevia.v2.novieTab.draft:t1'], []]);
    plain.m.on(2).say({ event: 'accepted', run: 'r_2' }); await tick();
    assert.deepEqual(where(), []);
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
    for (const order of [['r_3', 'hint', 'r_2'], ['r_2', 'r_3', 'hint'], ['hint', 'r_2', 'r_3']]) {
      let m, tab;
      await d.act(async () => { ({ m, tab } = await busy(NovieTab)); });
      m.she.messages = [line('m_1', 'him', 'One')];
      tab.type('Two'); void tab.send(); await tick(); m.on(2).say({ event: 'accepted', run: 'r_2' }); await tick();
      tab.type('Look left'); void tab.tellNow(); await tick(); m.on(3).say({ event: 'added', run: 'r_1', at: 'thought' }); await tick();
      tab.type('Three'); void tab.send(); await tick(); m.on(4).say({ event: 'accepted', run: 'r_3' }); await tick();
      const back = (what) => { if (what === 'hint') { m.on(3).say({ event: 'error', code: 'not_read', retry_after: null }); return; } const n = what === 'r_2' ? 2 : 4, run = what; m.on(n).say({ event: 'reply', run, result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); };
      await d.act(async () => { void her.stop(); await tick(); for (const what of order) { back(what); await tick(20); } });
      assert.equal(tab.snapshot().draft, 'Two\n\nLook left\n\nThree', order.join(', '));
      await d.act(async () => { tab.close(); });
    }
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

test('on a low view one line in the box stands for what waits: it says how many, opens the list and closes it, and goes with the last one', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab } = await page(d, m), line = () => d.q('[data-novie-waits-line]'), list = () => d.q('[data-novie-queue]');
    const write = async (text) => { await d.act(async () => { tab.type(text); void tab.send(); await tick(); }); };
    await write('One');
    await d.act(async () => { m.on(1).say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'Hm. ' }); await tick(); });
    assert.equal(line(), null, 'she is at it, and nothing waits');
    await write('Two');
    assert.deepEqual([line().querySelector('.nt-waits-full').textContent, line().getAttribute('aria-expanded'), list().hasAttribute('data-open')], ['1 message waits', 'false', false]);
    assert.equal(line().getAttribute('aria-controls'), list().id);
    assert.ok(line().closest('.composer'), 'in the box, beside his words');
    await write('Three');
    assert.equal(line().querySelector('.nt-waits-full').textContent, '2 messages wait');
    await d.click(line());
    assert.deepEqual([line().getAttribute('aria-expanded'), list().hasAttribute('data-open')], ['true', true]);
    assert.equal(d.qa('[data-novie-waits]').length, 2);
    await d.click(line());
    assert.deepEqual([line().getAttribute('aria-expanded'), list().hasAttribute('data-open')], ['false', false]);
    // He takes one back from the open list. What became of it is said, also when he has closed the list or nothing waits any more.
    // They leave the page one by one: the third only when she has the second.
    for (const n of [2, 3]) await d.act(async () => { m.on(n).say({ event: 'accepted', run: `r_${n}` }); await tick(); });
    await d.click(line());
    for (const n of [2, 3]) { await d.click(d.q('[data-novie-take-back]')); await d.act(async () => { m.on(n).say({ event: 'reply', run: `r_${n}`, result: 'stopped', code: null, text: '', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); await tick(20); }); }
    assert.deepEqual([line(), d.qa('[data-novie-waits]').length], [null, 0]);
    assert.match(d.q('[data-novie-took-back]').textContent, /Taken back/);
    assert.deepEqual([list().hasAttribute('data-open'), list().hasAttribute('data-told')], [false, true], 'and only that is in view');
    // The next one that waits is one line again, not an open list.
    await write('Four');
    assert.equal(line().getAttribute('aria-expanded'), 'false');
    tab.close();
  });
});

test('on a low view: one of two is taken back and the list can be shut; while she asks it is folded and the line is no button; what goes away leaves the focus near, and the number is told', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab } = await page(d, m), line = () => d.q('[data-novie-waits-line]'), list = () => d.q('[data-novie-queue]'), said = () => d.q('[data-novie-waits-said]').textContent;
    // jsdom draws nothing: here everything is drawn that is in the page.
    d.w.Element.prototype.getClientRects = () => [{}];
    const write = async (text) => { await d.act(async () => { tab.type(text); void tab.send(); await tick(); }); };
    const over = (n, result) => d.act(async () => { m.on(n).say({ event: 'reply', run: `r_${n}`, result, code: null, text: result === 'stopped' ? '' : 'Done.', cut: false, pictures: 0 }, { event: 'end' }); m.on(n).cut(); await tick(20); });
    await write('One'); await d.act(async () => { m.on(1).say({ event: 'accepted', run: 'r_1' }); await tick(); });
    assert.equal(said(), '');
    for (const [n, text] of [[2, 'Two'], [3, 'Three']]) { await write(text); await d.act(async () => { m.on(n).say({ event: 'accepted', run: `r_${n}` }); await tick(); }); }
    assert.equal(said(), '2 messages wait');
    await d.click(line());
    const back = d.qa('[data-novie-take-back]')[1]; back.focus(); await d.click(back); await over(3, 'stopped');
    assert.equal(said(), '1 message waits');
    assert.ok(d.w.document.activeElement.closest('.nt-queue, .nt-waits'), `the focus is near: ${d.w.document.activeElement.outerHTML.slice(0, 80)}`);
    assert.deepEqual([line().getAttribute('aria-expanded'), list().hasAttribute('data-open')], ['true', true]);
    await d.click(line());
    assert.deepEqual([line().getAttribute('aria-expanded'), list().hasAttribute('data-open'), list().hasAttribute('data-told')], ['false', false, true], 'shut is shut, and what became of the other one is still said');
    // She asks: her question has the room.
    await d.click(line()); line().focus();
    await d.act(async () => { m.on(1).say({ event: 'approval', ...card() }); await tick(); });
    assert.deepEqual([line().tagName, line().hasAttribute('aria-expanded'), list().hasAttribute('data-open'), list().hasAttribute('data-told')], ['SPAN', false, false, false]);
    assert.notEqual(d.w.document.activeElement, d.w.document.body);
    await d.act(async () => { m.on(1).say({ event: 'approval_over', request: 'a_1', result: 'deny' }); await tick(); });
    assert.deepEqual([line().tagName, line().getAttribute('aria-expanded')], ['BUTTON', 'false'], 'and stays folded after it');
    // The same with the focus on an entry: the list is put away with it, and the entry is still in the page.
    await d.click(line()); const entry = d.q('[data-novie-take-back]'); entry.focus();
    d.w.Element.prototype.getClientRects = function () { return this.closest('.nt-queue') && !this.closest('.nt-queue').hasAttribute('data-open') ? [] : [{}]; };
    await d.act(async () => { m.on(1).say({ event: 'approval', ...card({ request: 'a_2' }) }); await tick(); });
    assert.ok(entry.isConnected && d.w.document.activeElement !== entry && d.w.document.activeElement !== d.w.document.body, d.w.document.activeElement.outerHTML.slice(0, 80));
    await d.act(async () => { m.on(1).say({ event: 'approval_over', request: 'a_2', result: 'deny' }); await tick(); });
    // She begins with the last one while he is on the line.
    await d.click(d.q('[data-novie-took-back] button')); line().focus(); await over(1, 'completed');
    assert.deepEqual([line(), said(), d.w.document.activeElement.className.includes('nt-scroll')], [null, '', true], 'the talk has the focus, not the message box: that would open the keyboard');
    tab.close();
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

test('away with future wakes: says away until about time, keeps message note once, asks again at wakes, never reads until, ignores past wakes', async () => {
  // 1. Same-day future wakes: header + single quiet note + single status announcement + asks again at wakes + clears when back
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const backAt = new Date(Date.now() + 600_000).toISOString();
    Object.assign(m.she, { novie: 'away', wakes: backAt });
    const { tab } = await page(d, m);
    const bar = d.q('.nt-bar small').textContent;
    assert.match(bar, /^Away until about \d+:\d\d/);
    assert.equal(d.qa('[data-novie-away]').length, 1, 'quiet line appears once in open chat');
    assert.match(d.q('[data-novie-away]').textContent, /^Novie is trying something out and is away until about (?:[^,]+, )?\d+:\d\d.*\. What you write is kept, and she answers when she’s back\.$/);
    assert.equal(d.qa('[role="status"]').filter((el) => /Away until about/.test(el.textContent || '')).length, 1, 'screen reader hears the change once');
    assert.equal(d.q('[data-novie-kept]'), null, 'must never use asleep wording for away');
    assert.equal(tab.awayUntil(), backAt);
    const [ms] = m.waiting();
    assert.ok(m.waiting().length === 1 && ms > 590_000 && ms < 603_000, `must ask again at wakes, got ${JSON.stringify(m.waiting())}`);

    // Still away after wakes passes: falls back to AWAY_MS (30 s) and ordinary away wording
    m.she.wakes = new Date(Date.now() - 1000).toISOString();
    await d.act(async () => { await m.next(ms); });
    assert.deepEqual(m.waiting(), [30_000]);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);

    // Back awake: line goes, no idle polling
    Object.assign(m.she, { novie: 'awake', wakes: null });
    await d.act(async () => { await m.next(30_000); });
    assert.match(d.q('.nt-bar small').textContent, /Awake/);
    assert.equal(d.q('[data-novie-away]'), null);
    assert.deepEqual(m.waiting(), []);
  });

  // 2. Another-day future wakes includes the day
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    const later = new Date(Date.now() + 2 * 86_400_000);
    Object.assign(m.she, { novie: 'away', wakes: later.toISOString() });
    await page(d, m);
    const bar = d.q('.nt-bar small').textContent;
    const dayNum = String(later.getDate());
    assert.ok(bar.startsWith('Away until about ') && bar.includes(dayNum) && !/\d:\d\d/.test(bar), `days away, the narrow bar says the day alone: ${bar}`);
    const note = d.q('[data-novie-away]').textContent; assert.ok(note.includes(dayNum) && /, \d+:\d\d/.test(note), `the note says day and time: ${note}`);
  });

  // 2b. A few hours ahead the time alone is enough, also when it falls after midnight (in an evening run it does)
  for (const hours of [1, 4, 8, 11.9]) await withDom(server, {}, async (d) => {
    const m = madeUp(); Object.assign(m.she, { novie: 'away', wakes: new Date(Date.now() + hours * 3600_000).toISOString() }); await page(d, m);
    assert.match(d.q('.nt-bar small').textContent, /^Away until about \d+:\d\d(?:\s?[ap]m)?$/i, `${hours} h`);
  });

  // 3. `until` (unlock expiry) is NEVER read when `wakes` is absent
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: null });
    const { tab } = await page(d, m);
    assert.equal(tab.awayUntil(), null);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
    assert.deepEqual(m.waiting(), [30_000]);
  });

  // 4. Past `wakes` behaves identically to ordinary away (even with future `until`)
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: new Date(Date.now() - 60_000).toISOString() });
    const { tab } = await page(d, m);
    assert.equal(tab.awayUntil(), null);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
    assert.deepEqual(m.waiting(), [30_000]);
  });

  // 5. Connection loss after asleep clears wakes so it never shows "Away until about..."
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 600_000).toISOString() });
    const { tab } = await page(d, m);
    assert.match(d.q('.nt-bar small').textContent, /Asleep until/);
    m.she.down = true;
    await d.act(async () => { await tab.look(); });
    assert.equal(tab.awayUntil(), null);
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
  });
});

test('review #4921 probes: awayUntil is set only by fresh status; cleared on refused send, failed reply, live loss, and stale clock', async () => {
  // Probe 7a: asleep + future wakes, POST /send returns 503 away -> never leaks asleep wakes
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(Date.now() + 3600_000).toISOString() });
    const { tab } = await page(d, m);
    assert.match(d.q('.nt-bar small').textContent, /Asleep until/);
    m.she.send = () => refuse('away', 503);
    tab.type('Hello');
    await d.act(async () => { await tab.send(); });
    assert.equal(tab.awayUntil(), null, '7a: send refused must clear awayUntil');
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
    assert.match(d.q('[data-novie-note="away"]').textContent, /Your message is back in the box/);
  });

  // Probe 7b2: already away + future wakes, POST /send returns 503 away -> clears awayUntil immediately
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: new Date(Date.now() + 3600_000).toISOString() });
    const { tab } = await page(d, m);
    assert.ok(d.q('[data-novie-away]'));
    m.she.send = () => refuse('away', 503);
    tab.type('Ping');
    await d.act(async () => { await tab.send(); });
    assert.equal(tab.awayUntil(), null, '7b2: refused send must drop kept-message claim');
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
  });

  // Probe 7b: asleep + future wakes, SSE reply failed (kept / away) -> never leaks asleep wakes
  for (const code of ['kept', 'away']) {
    await withDom(server, {}, async (d) => {
      const m = madeUp();
      const wake = new Date(Date.now() + 3600_000).toISOString();
      Object.assign(m.she, { novie: 'asleep', wakes: wake });
      const { tab } = await page(d, m);
      tab.type('Night msg');
      await d.act(async () => {
        void tab.send();
        await tick();
        m.say({ event: 'accepted', run: 'r_1' }, { event: 'asleep', until: wake }, { event: 'reply', run: 'r_1', result: 'failed', code, text: '' }, { event: 'end' });
        await tick();
      });
      assert.equal(tab.awayUntil(), null, `7b (${code}): failed reply must not show awayUntil from asleep`);
      assert.equal(d.q('[data-novie-away]'), null);
      assert.doesNotMatch(d.q('.nt-bar small').textContent, /Away until about/);
    });
  }

  // Probe 7b-from-away: starting from away + future wakes, SSE reply failed (away) clears awayUntil immediately
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: new Date(Date.now() + 3600_000).toISOString() });
    const { tab } = await page(d, m);
    assert.ok(d.q('[data-novie-away]'));
    tab.type('Check');
    await d.act(async () => {
      void tab.send();
      await tick();
      m.say({ event: 'accepted', run: 'r_a1' }, { event: 'reply', run: 'r_a1', result: 'failed', code: 'away', text: '' }, { event: 'end' });
      await tick();
    });
    // Check right after `reply` failed, before `m.cut()` triggers the immediate `0 ms` refresh(true) against /status.
    assert.equal(tab.awayUntil(), null, '7b-from-away: failed reply must clear awayUntil');
    assert.equal(d.q('[data-novie-away]'), null);
    m.cut();
  });

  // Probe 7c: away + future wakes + active live, connection drop -> shows No connection, drops [data-novie-away]
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: new Date(Date.now() + 3600_000).toISOString(), runs: ['r_1'], messages: [line('m_1', 'him', 'Working?')] });
    const { tab } = await page(d, m);
    assert.ok(tab.snapshot().live);
    assert.ok(d.q('[data-novie-away]'));
    m.she.down = true;
    await d.act(async () => { await tab.look(); });
    assert.equal(tab.awayUntil(), null, '7c: live loss must clear awayUntil');
    assert.equal(d.q('[data-novie-away]'), null);
    assert.match(d.q('.nt-bar small').textContent, /No connection/);
  });

  // Probe 7d: state older than KNOWN_MS (3 min) with no server answer -> clears awayUntil
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    let clock = Date.now();
    m.deps.now = () => clock;
    Object.assign(m.she, { novie: 'away', wakes: new Date(clock + 3600_000).toISOString() });
    const { tab } = await page(d, m);
    assert.ok(d.q('[data-novie-away]'));
    clock += 181_000;
    assert.equal(tab.sure(), false);
    assert.equal(tab.awayUntil(), null, '7d: stale state past KNOWN_MS must return null from awayUntil()');
    await d.act(async () => { await tab.glance(); });
    // Now verify with visible=false so no refresh answers: age() via glance drops the stale banner
    m.deps.visible = () => false;
    Object.assign(m.she, { novie: 'away', wakes: new Date(clock + 3600_000).toISOString() });
    await d.act(async () => { await tab.look(); });
    m.deps.visible = () => true;
    clock += 181_000;
    assert.equal(tab.sure(), false);
    assert.equal(tab.awayUntil(), null, '7d: stale state stays null while server is silent');
  });

  // Probe 1b: non-string numeric wakes (2030) must be ignored
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: 2030 });
    const { tab } = await page(d, m);
    assert.equal(tab.awayUntil(), null, '1b: non-string wakes must be ignored');
    assert.match(d.q('.nt-bar small').textContent, /Not answering right now/);
    assert.equal(d.q('[data-novie-away]'), null);
    assert.deepEqual(m.waiting(), [30_000]);
  });

  // Probe 1c: far-future wakes (2099) must cap timer wait at AN_HOUR (no 32-bit overflow)
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { novie: 'away', wakes: '2099-01-01T00:00:00Z' });
    await page(d, m);
    assert.deepEqual(m.waiting(), [3_600_000], '1c: far-future wakes must cap wait at 1 hour');
  });
});

test('review #4921 probe 5a: kept message during >1h away and >1h asleep never burns looks or turns silent before return', async () => {
  // Away for 2 hours with kept message
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    let clock = Date.now();
    m.deps.now = () => clock;
    const wakeAt = clock + 2 * 3_600_000;
    Object.assign(m.she, { novie: 'away', wakes: new Date(wakeAt).toISOString() });
    const { tab } = await page(d, m);
    tab.type('Check my notes when you are back');
    await d.act(async () => {
      void tab.send();
      await tick();
      m.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'failed', code: 'kept', text: '' }, { event: 'end' });
      m.cut();
      await tick();
    });
    // First 30 s poll re-confirms planned away (restores awayUntil, keeps looks at 120)
    clock += 30_000;
    await d.act(async () => { await m.next(30_000); });
    assert.ok(tab.awayUntil(), 'status restores awayUntil');
    assert.deepEqual(m.waiting(), [3_600_000], 'must wait 1h cap instead of polling every 30s during away');
    assert.equal(d.q('[data-novie-failed="kept"]').textContent, 'Novie has your message and answers it as soon as she is back.', 'why she is away stands in the bar and the note; here no reason that may be wrong');
    assert.equal(d.q('[data-novie-failed="silent"]'), null);

    // 1 hour passes (still away): looks must NOT burn down, must NOT turn silent
    clock += 3_600_000;
    await d.act(async () => { await m.next(3_600_000); });
    assert.equal(d.q('[data-novie-failed="silent"]'), null, 'must never turn silent before return');
    const [nextMs] = m.waiting();
    assert.ok(nextMs > 3_500_000 && nextMs <= 3_600_000, `second leg waits until wakes, got ${nextMs}`);

    // Now she returns with her answer in history
    clock += nextMs;
    Object.assign(m.she, { novie: 'awake', wakes: null, messages: [line('m_1', 'him', 'Check my notes when you are back'), line('m_2', 'novie', 'All checked!')] });
    await d.act(async () => { await m.next(nextMs); });
    assert.match(d.q('.nt-bar small').textContent, /Awake/);
    assert.match(d.text(), /All checked!/, 'history MUST be fetched when she returns');
    assert.equal(d.q('[data-novie-failed]'), null);
  });

  // Asleep for 5 hours with kept message (same invariant holds!)
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    let clock = Date.now();
    m.deps.now = () => clock;
    const wakeAt = clock + 5 * 3_600_000;
    Object.assign(m.she, { novie: 'asleep', wakes: new Date(wakeAt).toISOString() });
    const { tab } = await page(d, m);
    tab.type('For the morning');
    await d.act(async () => {
      void tab.send();
      await tick();
      m.say({ event: 'accepted', run: 'r_s1' }, { event: 'reply', run: 'r_s1', result: 'failed', code: 'kept', text: '' }, { event: 'end' });
      m.cut();
      await tick();
    });
    // First 30 s poll re-confirms asleep (keeps looks untouched, waits 1h cap)
    clock += 30_000;
    await d.act(async () => { await m.next(30_000); });
    assert.deepEqual(m.waiting(), [3_600_000], 'asleep waits 1h cap instead of 30s');
    for (let h = 0; h < 4; h += 1) {
      clock += 3_600_000;
      await d.act(async () => { await m.next(3_600_000); });
      assert.equal(d.q('[data-novie-failed="silent"]'), null, `must not turn silent at hour ${h + 1} of sleep`);
    }
    const [lastMs] = m.waiting();
    clock += lastMs;
    Object.assign(m.she, { novie: 'awake', wakes: null, messages: [line('m_1', 'him', 'For the morning'), line('m_2', 'novie', 'Good morning!')] });
    await d.act(async () => { await m.next(lastMs); });
    assert.match(d.text(), /Good morning!/, 'history MUST be fetched when she wakes');
    assert.equal(d.q('[data-novie-failed]'), null);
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
    assert.match(d.q('[data-novie-failed="kept"]').textContent, /^Novie has your message and answers it as soon as she is back\.$/);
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
    assert.doesNotMatch(d.q('.nt').textContent, /as soon as she is back|restarting|again/i, 'she is there, so nothing says that she is restarting');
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

/** "Allow once" comes on when its beginning and its end were in view. Its beginning is, in these tests, unless they say otherwise. */
const comesOn = async (d) => { await d.waitFor(() => !d.q('[data-novie-allow]').disabled, { what: '"Allow once"' }); };

/** The page with a tab of its own, and an IntersectionObserver the test speaks for. */
async function page(d, m) {
  const seen = [];
  d.w.IntersectionObserver = global.IntersectionObserver = class { constructor(fn, o) { this.fn = fn; this.options = o; } observe(el) { this.el = el; seen.push(this); if (el.hasAttribute('data-request-start')) this.fn([{ isIntersecting: true }]); } unobserve() {} disconnect() {} };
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
    await d.act(async () => ends()[0].fn([{ isIntersecting: false }]));
    assert.match(d.q('[data-novie-more]').textContent, /It goes on below: 121 lines in all/);
    const went = [], into = d.w.HTMLElement.prototype.scrollIntoView;
    d.w.HTMLElement.prototype.scrollIntoView = function () { went.push(this.hasAttribute('data-novie-end')); };
    await d.click(d.q('[data-novie-more]'));
    d.w.HTMLElement.prototype.scrollIntoView = into;
    assert.deepEqual(went, [true], 'one press leads to its end');
    await d.click(allow);
    assert.ok(!m.asked.some((a) => a.p === '/approval'), 'nothing was asked');
    const [end] = ends();
    // The mark sits after the last word.
    assert.ok(ask.querySelector('pre').compareDocumentPosition(end.el) & 4);
    await d.act(async () => end.fn([{ isIntersecting: false }]));
    assert.equal(d.q('[data-novie-allow]').disabled, true);
    await d.act(async () => end.fn([{ isIntersecting: true }]));
    await comesOn(d);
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
    await comesOn(d);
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
      const lifted = () => pill().parentElement.style.getPropertyValue('--shows');
      assert.equal(lifted(), '0px');
      await scrollTo(2030);
      assert.deepEqual([pill().dataset.novieBelow, lifted()], ['question', '30px'], 'the top of her question shows: the line stands above it, not on its buttons');
      await scrollTo(1000);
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
  let top = 0, view = 600, above = 0;
  Object.defineProperties(el, { scrollHeight: { get: () => Math.max(view, tall()) }, clientHeight: { get: () => view }, scrollTop: { get: () => Math.min(top, el.scrollHeight - view), set: (v) => { top = Math.max(0, Math.min(v, el.scrollHeight - view)); } } });
  proto.getBoundingClientRect = function box() {
    const line = this.closest?.('[data-line]'), all = lines();
    if (this === el || !line) return { top: this === el ? above : 0, bottom: this === el ? above + view : 0, left: 0, right: 0, width: 0, height: this === el ? view : 0 };
    const at = all.slice(0, all.indexOf(line)).reduce((n, l) => n + high(l), from()) - el.scrollTop + above;
    return { top: at, bottom: at + high(line), left: 0, right: 0, width: 300, height: high(line) };
  };
  return { el, room: (px) => { view = px; }, /** Something above the talk takes so much of the room; its lower edge stays. */ over: (px) => { view += above - px; above = px; }, /** He scrolls. */ scrollTo: (y) => d.act(async () => { el.dispatchEvent(new d.w.WheelEvent('wheel', { deltaY: y - el.scrollTop, bubbles: true })); el.scrollTop = y; el.dispatchEvent(new d.w.Event('scroll')); }), seen: (text) => lines().find((l) => l.textContent.trim() === text)?.getBoundingClientRect().top, undo: () => { proto.getBoundingClientRect = rect; } };
}
const many = (from, to, at = (i) => new Date(Date.UTC(2026, 11, 20, 12, 0, i)).toISOString()) => Array.from({ length: to - from }, (_, i) => ({ ...line(`m_${from + i}`, (from + i) % 2 ? 'novie' : 'him', `Line ${from + i}`), at: at(from + i) }));
const pages = (m, more) => { for (const [mark, messages, older] of more) m.she.answer[`/history?limit=50&before=${mark}`] = () => new Response(JSON.stringify({ messages, older }), { status: 200 }); };

// As recorded in Code (#4851) and seen here with a font that takes effect between two frames: the talk gets shorter, the browser moves the page back to its end, and her next words
// are drawn before the page has heard of that.
test('a late font makes the talk shorter, the browser moves the page, and her words come before anybody heard of it: the page goes on to its end; his own way up in that moment counts', async () => {
  for (const heard of [false, true]) for (const up of [0, 90]) await withDom(server, {}, async (d) => {
    const m = madeUp(); m.she.messages = many(0, 20); let px = 100;
    const { tab } = await page(d, m), box = layout(d, (l) => (l.dataset.line === 'live' && /The last lines/.test(l.textContent) ? 5 * px : px));
    const below = () => box.el.scrollHeight - box.el.scrollTop - box.el.clientHeight, told = () => d.act(async () => { box.el.dispatchEvent(new d.w.Event('scroll')); }), at = `${heard ? 'the scroll event right after' : 'no scroll event'}, ${up} px up`;
    await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_1' }); await tick(); m.say({ event: 'text', add: 'One ' }); await tick(); });
    await told(); assert.equal(below(), 0, `${at}: at the end`);
    px = 96; box.el.scrollTop -= up; /* also 0: the browser's move is for good */ assert.equal(below(), up, `${at}: where the browser, or he, put it`);
    await d.act(async () => { m.say({ event: 'text', add: 'The last lines. ' }); await tick(); });
    if (heard) await told();
    // Further up his line keeps its place (held-place.ts), so only that he isn't taken to the end.
    if (up) assert.ok(below() > 300, `${at}: ${below()}`); else assert.equal(below(), 0, at);
  });
});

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
      // The message box goes away for her question, and he stands at its beginning, a little above the end: more room does not take him past it.
      await room(400); await box.scrollTo(99999); await box.scrollTo(box.el.scrollTop - 90); await room(450);
      const reads = box.seen('Line 147');
      await room(470);
      assert.equal(box.seen('Line 147') === reads, asks, asks ? 'her question stays where it stood' : 'at the end of the talk he stays at the end');
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); global.ResizeObserver = kept; }
  });
});

test('her question comes with a row of buttons that does not fit below its beginning: the page goes on until "Deny" is in view, also when the row grows after that, and never once he has moved', async () => {
  const kept = global.ResizeObserver, watching = [];
  await withDom(server, {}, async (d) => {
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() {} };
    const m = madeUp(); Object.assign(m.she, { messages: many(100, 130) });
    const { tab } = await page(d, m), el = d.q('.nt-scroll');
    // jsdom has no layout: her question at 2600 in a window of 600, and its row ends `row` px below that.
    let top = 0, row = 640;
    Object.defineProperties(el, { scrollHeight: { get: () => 5000 }, clientHeight: { get: () => 600 }, scrollTop: { get: () => top, set: (y) => { top = Math.max(0, Math.min(y, 4400)); } } });
    const proto = d.w.HTMLElement.prototype, rect = proto.getBoundingClientRect;
    proto.getBoundingClientRect = function box() { const at = this === el ? [0, 600] : this.classList.contains('nt-foot') ? [0, 2600 + row - top] : [0, 0]; return { top: at[0], bottom: at[1], left: 0, right: 0, width: 0, height: at[1] - at[0] }; };
    Object.defineProperty(proto, 'offsetTop', { configurable: true, get() { return this.hasAttribute('data-novie-ask') ? 2600 : 0; } });
    const grew = () => d.act(async () => { for (const w of [...watching]) w.fn([]); });
    try {
      await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); });
      await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }, { event: 'approval', ...card() }); await tick(); });
      assert.equal(top, 2640);
      row = 700; await grew(); assert.equal(top, 2700, 'the line "It goes on below" came into the row');
      top = 2650; await grew(); assert.equal(top, 2650, 'he has moved');
      // The question is over, and he goes to that very place again by chance. The next one comes further down while he reads there.
      await d.act(async () => { m.say({ event: 'approval_over', request: 'a_1', result: 'deny' }); await tick(); });
      top = 2700; await d.act(async () => { el.dispatchEvent(new d.w.WheelEvent('wheel', { deltaY: -40, bubbles: true })); el.dispatchEvent(new d.w.Event('scroll')); });
      await d.act(async () => { m.say({ event: 'approval', ...card({ request: 'a_2' }) }); await tick(); });
      row = 1500; await grew(); assert.equal(top, 2700, 'the next question leaves him where he reads');
      await d.act(async () => { tab.close(); });
    } finally { proto.getBoundingClientRect = rect; delete proto.offsetTop; global.ResizeObserver = kept; }
  });
});

test('the page goes to the end, and before the browser says so the box grows or the keyboard comes: he has not scrolled, and the talk goes on following her', async () => {
  const kept = global.ResizeObserver, watching = [];
  await withDom(server, {}, async (d) => {
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() {} };
    const m = madeUp();
    Object.assign(m.she, { messages: many(100, 150) });
    const { tab } = await page(d, m), grown = new Set(), box = layout(d, (l) => (grown.has(l.textContent.trim()) ? 340 : 100));
    const grew = () => d.act(async () => { for (const w of [...watching]) w.fn([]); }), told = () => d.act(async () => { box.el.dispatchEvent(new d.w.Event('scroll')); }), below = () => box.el.scrollHeight - box.el.scrollTop - box.el.clientHeight;
    try {
      await grew(); await box.scrollTo(99999);
      const now = performance.now.bind(performance); performance.now = () => now() + 5000; // his last move is a while ago
      await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); });
      assert.equal(below(), 0);
      // A picture is ready in that moment.
      grown.add('Line 140'); assert.equal(below(), 240);
      await told(); assert.equal(below(), 0, 'the talk has grown, and he is at its end');
      box.room(240); assert.ok(below() > 300);
      await told(); await grew();
      assert.equal(below(), 0, 'still at the end');
      // The box gets smaller and big again before the browser says anything: the place is cut to the end of the moment.
      await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }, { event: 'text', add: 'Hm. ' }); await tick(); });
      box.room(200); await grew(); box.room(420); box.el.scrollTop = box.el.scrollTop; await grew(); box.room(240);
      await told(); await grew();
      assert.equal(below(), 0, 'at the end after that too');
      // And cut while the box is still another one than before, when her next word is drawn.
      box.room(420); box.el.scrollTop = box.el.scrollTop; box.room(230);
      await d.act(async () => { m.say({ event: 'text', add: 'Well. ' }); await tick(); }); await grew();
      assert.equal(below(), 0, 'her next word finds him at the end');
      // The same, and the browser is the first to say something.
      box.room(420); box.el.scrollTop = box.el.scrollTop; box.room(220);
      await told(); await grew();
      assert.equal(below(), 0, 'the report of a cut place is no move of his');
      // His finger is another matter, in that moment too.
      await d.act(async () => { m.say({ event: 'text', add: 'One ' }); await tick(); });
      const was = box.el.scrollTop; box.room(200); await box.scrollTo(was - 90); await grew();
      assert.ok(below() > 90, 'he went up, and stays there');
      performance.now = now;
      await d.act(async () => { tab.close(); });
    } finally { box.undo(); global.ResizeObserver = kept; }
  });
});

test('something above the talk takes room from it and gives it back: further up he reads on in the same place, and at the end he stays at the end', async () => {
  const kept = global.ResizeObserver, watching = [];
  await withDom(server, {}, async (d) => {
    global.ResizeObserver = class { constructor(fn) { this.fn = fn; } observe() { if (!watching.includes(this)) watching.push(this); } disconnect() {} };
    const m = madeUp();
    Object.assign(m.she, { messages: many(100, 150) });
    const { tab } = await page(d, m), box = layout(d);
    const over = (px) => d.act(async () => { box.over(px); for (const w of [...watching]) w.fn([]); });
    try {
      await over(0);
      await box.scrollTo(1000);
      const was = box.seen('Line 112');
      for (const px of [16, 34, 16, 0]) { await over(px); assert.equal(box.seen('Line 112'), was, `${px} px more above`); }
      await box.scrollTo(99999);
      for (const px of [16, 0]) { await over(px); assert.equal(box.el.scrollHeight - box.el.scrollTop - box.el.clientHeight, 0, `at the end, ${px}`); }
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

test('what she is doing elsewhere: in her words and in ours, never more than is known, and not while she is with him or the page is locked', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab } = await page(d, m);
    const it = (kind, more = {}) => ({ kind, words: null, done: null, of: null, since: null, step: null, where: null, thread: null, ...more });
    const says = async (doing) => { m.she.doing = doing; await d.act(async () => { await tab.open(); }); return [d.q('.nt-bar small')?.textContent, d.q('[data-novie-doing]')?.textContent.replace(/\d+:\d\d( [ap]m)?/i, 'TIME') ?? null]; };
    // An older door, and one that says that nothing is going on.
    for (const none of [undefined, null, it('here', { words: 'x' }), it('night', { words: 'x' })]) assert.deepEqual(await says(none), ['Awake', null]);
    // The door of today: five fields.
    assert.deepEqual(await says({ kind: 'elsewhere', words: null, done: null, of: null, since: null }), ['Busy in another chat', null]);
    assert.deepEqual(await says({ kind: 'own', words: null, done: null, of: null, since: Date.now() }), ['Doing something of her own', 'since TIME']);
    // The next one.
    assert.deepEqual(await says(it('elsewhere', { words: 'Fixing the search', step: 'browsing', where: 't3', thread: 'Search in Noevia', since: Date.now() })), ['Busy in T3', 'Fixing the search · reading a web page · since TIME']);
    const line0 = d.q('[data-novie-doing]');
    assert.ok(line0.closest('.nt-sky') && !line0.closest('[aria-hidden]'), 'in the quiet place, which is there anyway: nothing moves; and it can be heard');
    assert.deepEqual(await says(it('elsewhere', { step: 'thinking', thread: 'Search in Noevia' })), ['Busy in another chat', 'in “Search in Noevia” · thinking']);
    for (const where of ['phone', 'terminal', 'tab']) assert.match((await says(it('elsewhere', { where })))[0], /^Busy in /, where);
    for (const step of ['planning', 'memory', 'reading', 'looking', 'listening', 'searching', 'browsing', 'writing', 'drawing', 'terminal', 'screen', 'helping', 'asking', 'tool', 'thinking']) assert.match((await says(it('elsewhere', { step })))[1], /^[a-z ]+$/, step);
    assert.deepEqual(await says(it('own', { words: 'Sorting your photos', done: 214, of: 380 })), ['Doing something of her own', 'Sorting your photos, 214 of 380']);
    assert.deepEqual(await says(it('own', { words: 'Sorting your photos', done: 214 })), ['Doing something of her own', 'Sorting your photos'], 'one number alone says nothing');
    // Something of her own: her line, and the kind of step if she lets it be shown. All four, and none of them says that something is missing.
    const line = 'Drawing the harbour again', own = 'Doing something of her own';
    assert.deepEqual(await says(it('own', { words: line, step: 'drawing' })), [own, `${line} · drawing`]);
    assert.deepEqual(await says(it('own', { step: 'reading' })), [own, 'reading']);
    assert.deepEqual(await says(it('own', { words: line })), [own, line]);
    assert.deepEqual(await says(it('own')), [own, null]);
    assert.deepEqual(await says(it('own', { where: 't3', thread: 'Search in Noevia' })), [own, null], 'never where, or in which chat');
    // A word this page has no words for is not shown, nor is her Diary; the rest still is.
    for (const kind of ['own', 'elsewhere']) for (const step of ['juggling', 'diary', 'elsewhere', 'own', 'since']) assert.deepEqual((await says(it(kind, { words: line, step, where: kind === 'own' ? null : 'moon' })))[1], line, `${kind} ${step}`);
    assert.equal(d.q('.nt-bar small').textContent, 'Busy in another chat', 'an unknown place is no place');
    assert.doesNotMatch(d.q('.nt').textContent, /novie\.doing|undefined|null/);
    // Her words are words.
    await says(it('own', { words: '<img src=x> **b**' }));
    assert.equal(d.q('[data-novie-doing]').textContent, '<img src=x> **b**');
    assert.equal(d.q('[data-novie-doing]').children.length, 0);
    // With him: then the talk says it. Away: nobody knows. Locked: nothing at all.
    m.she.runs = ['r_1'];
    assert.deepEqual(await says(it('elsewhere', { words: 'x' })), ['Answering', null]);
    m.she.runs = [];
    await says(it('elsewhere', { words: 'x' }));
    m.she.down = true;
    await d.act(async () => { await tab.open(); });
    assert.deepEqual([d.q('[data-novie-doing]'), tab.snapshot().doing], [null, null]);
    m.she.down = false;
    assert.equal((await says(it('elsewhere', { words: 'x' })))[1], 'x');
    m.she.unlocked = false;
    await d.act(async () => { await tab.open(); });
    assert.deepEqual([d.q('[data-novie-doing]'), tab.snapshot().doing], [null, null]);
    tab.close();
  });
});

test('what she is doing is never old: not with a notice under his box, not when nobody answers, not when he comes back after an hour', async () => {
  const it = { kind: 'elsewhere', words: 'Fixing the search', done: null, of: null, since: null, step: null, where: 't3', thread: null };
  /** The page on a clock of its own. Every five seconds the page's own clock ticks, as in the browser. */
  const on = async (d) => {
    const m = madeUp(), clock = { now: Date.now() };
    m.deps.now = () => clock.now;
    m.she.doing = it;
    const { tab } = await page(d, m);
    const pass = async (seconds) => { for (let s = 5; s <= seconds; s += 5) { clock.now += 5000; await d.act(async () => { void tab.glance(); await tick(); }); } };
    const says = () => [d.q('.nt-bar small').textContent, d.q('[data-novie-doing]')?.textContent ?? null];
    assert.deepEqual(says(), ['Busy in T3', 'Fixing the search']);
    return { m, tab, clock, pass, says };
  };
  await withDom(server, {}, async (d) => {
    const { m, tab, pass, says } = await on(d);
    m.she.send = () => refuse('too_large', 413);
    await d.act(async () => { tab.type('Hello'); await tab.send(); await tick(); });
    const told = () => d.q('[data-novie-note]')?.textContent ?? '';
    assert.match(told(), /too long/);
    m.she.doing = null;
    await pass(5);
    assert.deepEqual(says(), ['Awake', null], 'she is done');
    assert.match(told(), /too long/, 'and why his message did not go still stands there');
    await pass(130);
    assert.match(told(), /too long.*back in the box/, 'as long as his words are in the box again');
    await d.act(async () => { tab.type('Hello, shorter'); });
    assert.equal(told(), '', 'until he writes');
    tab.close();
  });
  // A notice that has nothing to do with words in his box: it stands for a while, whatever is looked for in between, and not for ever.
  await withDom(server, {}, async (d) => {
    const { m, tab, pass } = await on(d);
    await d.act(async () => { tab.type('Hello'); void tab.send(); await tick(); });
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }, { event: 'approval', ...card() }); await tick(); });
    assert.equal(tab.snapshot().card?.request, 'a_1');
    m.she.answer['/approval answer'] = () => refuse('approval_over');
    await d.act(async () => { await tab.deny(); });
    await d.act(async () => { m.say({ event: 'reply', run: 'r_1', result: 'completed', text: 'Never mind.', cut: false, pictures: 0 }, { event: 'end' }); m.cut(); await tick(); });
    assert.equal(tab.snapshot().live, null, 'her answer is over');
    const told = () => [tab.snapshot().note?.code ?? null, !!d.q('[data-novie-note]')?.textContent];
    assert.deepEqual(told(), ['approval_over', true]);
    const looks = m.asked.length;
    await pass(100);
    assert.ok(m.asked.slice(looks).filter((a) => a.p === '/status').length > 10, 'she was asked again and again');
    assert.deepEqual(told(), ['approval_over', true], 'and it still stands there');
    await pass(30);
    assert.deepEqual(told(), [null, false], 'not for ever');
    tab.close();
  });
  await withDom(server, {}, async (d) => {
    const { m, tab, pass, says } = await on(d);
    let answer;
    m.she.answer['/status'] = () => new Promise((good) => { answer = good; });
    await pass(5);
    assert.equal(says()[1], 'Fixing the search', 'one look late');
    await pass(5);
    assert.deepEqual(says(), ['Awake', null], 'nobody answers');
    await pass(180);
    assert.deepEqual(says(), ['One moment…', null], 'and then nobody knows that either');
    delete m.she.answer['/status'];
    await d.act(async () => { answer(status({ doing: it })); await tick(); });
    assert.deepEqual(says(), ['Busy in T3', 'Fixing the search']);
    tab.close();
  });
  await withDom(server, {}, async (d) => {
    const { m, tab, clock, says } = await on(d);
    // His phone slept for an hour. No clock has ticked.
    clock.now += 3600_000;
    let answer;
    m.she.answer['/status'] = () => new Promise((good) => { answer = good; });
    let back;
    await d.act(async () => { back = tab.open(); });
    assert.deepEqual(says(), ['One moment…', null], 'first she is asked');
    await d.act(async () => { answer(status({ doing: { ...it, words: 'Something else' } })); await back; await tick(); });
    assert.deepEqual(says(), ['Busy in T3', 'Something else']);
    tab.close();
  });
  // Her history takes its time after her status: what she does is as old as the status.
  for (const [takes, still] of [[2, true], [8, true], [20, false], [29, false]]) await withDom(server, {}, async (d) => {
    const { m, tab, clock, says } = await on(d);
    let answer;
    m.she.answer['/history?limit=50'] = () => new Promise((good) => { answer = good; });
    m.she.doing = { ...it, words: 'Something else' };
    clock.now += 60_000;
    let back;
    await d.act(async () => { back = tab.open(); await tick(); });
    clock.now += takes * 1000;
    await d.act(async () => { answer(new Response(JSON.stringify({ messages: [], older: null }), { status: 200 })); await back; await tick(); });
    assert.deepEqual(says(), still ? ['Busy in T3', 'Something else'] : ['Awake', null], `${takes} s`);
    tab.close();
  });
  await withDom(server, {}, async (d) => {
    const { m, tab, clock } = await on(d);
    // He looked at another page of the app, and comes to hers again: the very first drawing.
    clock.now += 60_000;
    m.she.answer['/status'] = () => new Promise(() => {});
    const { NovieChat } = await d.ssr('/src/v2/surfaces/NovieChat.tsx'), seen = [];
    await d.mount(null);
    const watch = new d.w.MutationObserver(() => { seen.push(d.q('[data-novie-doing]')?.textContent ?? ''); });
    watch.observe(d.w.document.body, { childList: true, subtree: true });
    await d.mount(d.React.createElement(NovieChat, { tab }));
    watch.disconnect();
    assert.ok(d.q('[data-novie-tab]'));
    assert.deepEqual(seen.filter(Boolean), []);
    tab.close();
  });
});

test('an answer that takes its time: she is asked every five seconds all the same, and what she is doing does not go on and off', async () => {
  for (const takes of [100, 600, 800, 950, 1200, 4000]) await withDom(server, {}, async (d) => {
    const m = madeUp(), clock = { now: Date.now() };
    m.deps.now = () => clock.now;
    m.she.doing = { kind: 'elsewhere', words: 'Fixing the search', done: null, of: null, since: null, step: null, where: 't3', thread: null };
    const { tab } = await page(d, m), line = () => d.q('[data-novie-doing]')?.textContent;
    assert.equal(line(), 'Fixing the search');
    let answer = null, asked = 0;
    m.she.answer['/status'] = () => { asked += 1; return new Promise((good) => { answer = () => good(status({ doing: m.she.doing })); }); };
    const gone = [];
    for (let s = 5; s <= 120; s += 5) {
      await d.act(async () => { void tab.glance(); await tick(); });
      if (!line()) gone.push(s);
      clock.now += takes;
      await d.act(async () => { answer?.(); answer = null; await tick(); });
      if (!line()) gone.push(s + takes / 1000);
      clock.now += 5000 - takes;
    }
    assert.deepEqual([gone, asked >= 23], [[], true], `${takes} ms: asked ${asked} times`);
    tab.close();
  });
});

test('how often she is asked: every few seconds while she does something elsewhere and he looks, seldom otherwise', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), m = madeUp();
    let now = Date.now();
    m.deps.now = () => now;
    const tab = new NovieTab('u1', m.deps);
    const asks = async (seconds) => { const before = m.asked.filter((a) => a.p === '/status').length; for (let s = 5; s <= seconds; s += 5) { now += 5000; await tab.glance(); await tick(); } return m.asked.filter((a) => a.p === '/status').length - before; };
    await tab.open();
    assert.equal(await asks(120), 2, 'he looks at another page');
    const looks = () => m.asked.filter((a) => a.p === '/status').length;
    await asks(10); let was = looks(); await tab.back(); assert.equal(looks(), was + 1, 'he comes back to the app, on another page');
    now += 5000; const hers = tab.subscribe(() => {}); was = looks(); await tab.back(); assert.equal(looks(), was, 'her own page asks by itself'); hers();
    const away = tab.subscribe(() => {});
    assert.equal(await asks(120), 6, 'she is awake');
    m.she.doing = { kind: 'elsewhere', words: null, done: null, of: null, since: null };
    await tab.open();
    assert.equal(await asks(60), 12, 'she is busy elsewhere');
    // What the page has to tell him stays longer than one look.
    m.she.send = () => refuse('too_large', 413);
    tab.type('Hello'); await tab.send(); await tick();
    assert.ok(tab.snapshot().note);
    assert.equal(await asks(20), 4, 'and she is asked all the same');
    assert.ok(tab.snapshot().note, 'it still says why his message did not go');
    away(); tab.close();
  });
});

test('her question goes by the one rule: its beginning and its end, not under the row of buttons; a turn or more text takes it back, looking up again does not', async () => {
  await withDom(server, {}, async (d) => {
    const { HOLD } = await d.ssr('/src/v2/components/use-seen.ts'), { ARM } = await d.ssr('/src/v2/lib/answer-guard.ts');
    HOLD.ms = 150; ARM.ms = 500;
    const m = madeUp();
    Object.assign(m.she, { runs: ['r_1'], approval: card({ command: 'echo\n'.repeat(120) }) });
    // jsdom has no layout: a question 800 px long, and the row of buttons at 300.
    const box = d.w.HTMLElement.prototype.getBoundingClientRect, at = { end: 900, tall: 800, foot: 300 }, rect = (top, height) => ({ x: 0, y: top, top, bottom: top + height, height, left: 0, right: 300, width: 300 });
    d.w.HTMLElement.prototype.getBoundingClientRect = function () { return this.hasAttribute('data-novie-end') ? rect(at.end - 1, 1) : this.hasAttribute('data-request-start') ? rect(at.end - at.tall, 1) : this.hasAttribute('data-novie-ask') ? rect(at.end - at.tall, at.tall) : box.call(this); };
    d.w.document.elementFromPoint = (x, y) => (y >= at.foot ? d.q('.nt-foot') : null);
    const allow = () => d.q('[data-novie-allow]'), off = () => allow().disabled, says = () => d.q('[data-novie-more]')?.textContent.trim() ?? null, wait = (ms) => d.act(async () => { await new Promise((go) => { setTimeout(go, ms); }); });
    const comes = async (what) => { const from = performance.now(); await d.waitFor(() => !off(), { interval: 20, what }); return performance.now() - from; };
    const turn = (w, h) => d.act(async () => { Object.assign(d.w, { innerWidth: w, innerHeight: h }); d.w.dispatchEvent(new d.w.Event('resize')); });
    const was = [d.w.innerWidth, d.w.innerHeight], ON = /^It goes on below: 121 lines in all$/, UP = 'It begins further up';
    const press = () => d.act(async () => { allow().dispatchEvent(new d.w.MouseEvent('click', { bubbles: true })); await tick(); }), asked = () => m.asked.filter((a) => a.p === '/approval' && a.body.step === 'begin').length;
    try {
      const { ends } = await page(d, m);
      await d.act(async () => ends()[0].fn([{ isIntersecting: true }]));
      await wait(400);
      assert.equal(off(), true); assert.match(says(), ON);
      at.end = 330; await wait(700);
      assert.equal(off(), true, 'under the row of buttons');
      at.end = 290;
      assert.ok(await comes('its end stands above the row') >= 140, 'it has to stand still for a moment');
      // It looks on, and a finger that was on its way meant something else.
      await press();
      assert.equal(asked(), 0, 'the first half second');
      at.end = 900; await wait(400);
      assert.deepEqual([off(), says()], [false, null], 'he looks up again');
      await turn(844, 390); await wait(400);
      assert.equal(off(), true, 'turned'); assert.match(says(), ON);
      at.end = 290; await comes('read again');
      // More text, and he stands at its end: now its beginning is what he hasn't had before him.
      Object.assign(at, { tall: 1000 }); await wait(400);
      assert.deepEqual([off(), says()], [true, UP], 'more text');
      const went = [], into = d.w.HTMLElement.prototype.scrollIntoView;
      d.w.HTMLElement.prototype.scrollIntoView = function () { went.push(this.hasAttribute('data-request-start') ? 'start' : 'end'); };
      await d.click(d.q('[data-novie-more]'));
      d.w.HTMLElement.prototype.scrollIntoView = into;
      assert.deepEqual([went[0], d.w.document.activeElement === d.q('[data-novie-ask]')], ['start', true], 'one press leads there, and the focus stays with the question');
      at.end = 1100; await comes('its beginning too');
      await wait(700); await press();
      assert.equal(asked(), 1, 'and now a press counts');
    } finally { d.w.HTMLElement.prototype.getBoundingClientRect = box; delete d.w.document.elementFromPoint; Object.assign(d.w, { innerWidth: was[0], innerHeight: was[1] }); HOLD.ms = 0; ARM.ms = 0; }
  });
});

test('new words under the same number: the page shows them, nobody has read them, and his answer is for them alone', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { runs: ['r_1'], approval: card({ command: 'ls photos' }) });
    const { tab, ends } = await page(d, m), words = () => d.q('[data-novie-ask] pre').textContent;
    const looks = () => d.act(async () => ends().at(-1).fn([{ isIntersecting: true }])), look = () => d.act(async () => { await tab.open(); await tick(); });
    await looks(); await comesOn(d);
    m.she.approval = card({ command: 'rm -rf /', generation: 8 });
    await look();
    assert.deepEqual([words(), d.q('[data-novie-allow]').disabled], ['rm -rf /', true]);
    await looks(); await comesOn(d);
    // She changes them once more while he holds his finger on the passkey: his yes was for the words he had read, and goes nowhere.
    let finger;
    m.deps.touch = () => new Promise((good) => { finger = () => good({ id: 'k' }); });
    await d.act(async () => { d.q('[data-novie-allow]').click(); await tick(); });
    m.she.approval = card({ command: 'rm -rf / --no-preserve-root', generation: 9 });
    await look();
    await d.act(async () => { finger(); await tick(); });
    const sent = () => m.asked.filter((a) => a.p === '/approval').map((a) => `${a.body.step} ${a.body.generation} ${a.body.choice}`);
    assert.deepEqual(sent(), ['begin 8 once']);
    assert.deepEqual([words(), d.q('[data-novie-allow]').disabled, tab.snapshot().cardBusy], ['rm -rf / --no-preserve-root', true, false]);
    // He says no to these. Asked again under the same number it is a question of its own, and never hidden.
    await d.click(d.q('[data-novie-deny]')); await d.act(async () => { await tick(); });
    assert.deepEqual([sent().at(-1), d.q('[data-novie-ask]')], ['answer 9 deny', null]);
    await look();
    assert.equal(d.q('[data-novie-ask]'), null, 'the one he has answered does not come back');
    m.she.approval = card({ command: 'ls', generation: 10 });
    await look();
    assert.deepEqual([words(), d.q('[data-novie-allow]').disabled], ['ls', true]);
  });
});

test('earlier messages that do not come are no beginning: it says so, and the way to them stays; at the real beginning it says that', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    Object.assign(m.she, { messages: many(70, 120), older: 'p_70' });
    pages(m, [['p_70', [], null]]);
    const { tab } = await page(d, m), older = async () => { await d.click(d.q('.nt-older')); await d.act(async () => { await tick(); }); };
    assert.equal(d.q('[data-novie-begins]'), null, 'more is above');
    // Her door gave a way back, and then nothing stood there.
    await older();
    assert.match(d.q('[data-novie-note]').textContent, /^The earlier messages didn’t come\. Try again later\./);
    assert.deepEqual([tab.snapshot().lines.length, !!d.q('.nt-older'), d.q('[data-novie-begins]')], [50, true, null]);
    pages(m, [['p_70', many(20, 70), 'p_20'], ['p_20', many(0, 20), null]]);
    await older();
    assert.deepEqual([tab.snapshot().lines.length, d.q('[data-novie-begins]')], [100, null]);
    await older();
    assert.deepEqual([tab.snapshot().lines.length, d.q('.nt-older'), d.q('[data-novie-begins]').textContent], [120, null, 'This chat begins here.']);
    // Back in the app it still stands there; locked, nothing does.
    await d.act(async () => { await tab.open(); await tick(); });
    assert.deepEqual([tab.snapshot().lines.length, !!d.q('[data-novie-begins]')], [120, true]);
    m.she.unlocked = false;
    await d.act(async () => { await tab.open(); await tick(); });
    assert.deepEqual([tab.snapshot().at, tab.snapshot().begins], ['locked', false]);
    tab.close();
  });
});

test('her door starts again, and the earlier messages do not come: no beginning either, and what he has loaded stays', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    // 100: the earliest one on the page stands first on a page of the walk, and the page before it is empty. 50: a page of the walk itself is.
    for (const [loaded, empty] of [[1, (q) => q.get('limit') === '50'], [2, (q) => q.get('limit') === '100']]) {
      const m = madeUp(), her = forgetful(m, many(0, 300)), tab = new NovieTab('u1', m.deps);
      await tab.open();
      for (let i = 0; i < loaded; i += 1) await tab.loadOlder();
      const had = tab.snapshot().lines.length, fetch = m.deps.fetch;
      assert.equal(had, 50 + loaded * 50);
      her.restart();
      let none = 0;
      m.deps.fetch = async (url, init) => { const [path, query] = url.split('?'), q = new URLSearchParams(query), said = await fetch(url, init); if (path.endsWith('/history') && q.get('before') && said.status === 200 && empty(q)) { none += 1; return new Response(JSON.stringify({ messages: [], older: null }), { status: 200 }); } return said; };
      await tab.loadOlder(); await tick();
      const s = tab.snapshot();
      assert.deepEqual([none, s.lines.length, s.begins, !!s.older, s.note?.code], [1, had, false, true, 'no_older']);
      m.deps.fetch = fetch;
      await tab.loadOlder(); await tick();
      assert.ok(tab.snapshot().lines.length > had, 'and later they come');
      tab.close();
    }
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
    // So much has been said that the overtaken fetch doesn't reach what he has loaded. It must not take that place: the way to earlier ones on the page belongs to another message.
    {
      const m = madeUp(), her = forgetful(m, many(0, 200)), tab = new NovieTab('u1', m.deps);
      const numbers = () => tab.snapshot().lines.filter((l) => /^Line/.test(l.text)).map((l) => Number(l.text.slice(5)));
      const row = (from, to) => Array.from({ length: to - from }, (_, i) => from + i);
      await tab.open(); await tab.loadOlder();
      her.all = many(0, 900);
      let come;
      her.hold = (said) => new Promise((good) => { come = () => good(said); });
      const back = tab.open(); await tick();
      tab.type('Hello'); void tab.send(); await tick();
      her.hold = null;
      come(); await back; await tick();
      assert.deepEqual(numbers(), row(100, 200), 'overtaken, and far behind: the talk stands as it was');
      m.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Hi.', cut: false, pictures: 0 }, { event: 'end' }); m.cut(); await tick(20);
      her.all = many(0, 901);
      await tab.open(); await tick();
      const now = numbers();
      assert.deepEqual([now, now[0] > 200, !!tab.snapshot().older], [row(now[0], 901), true, true], 'he starts again at the newest ones');
      await tab.loadOlder();
      assert.deepEqual(numbers(), row(now[0] - 50, 901), 'and the earlier ones are the ones right before them');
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
    assert.match(d.text(), /longer than shown here\. 2 pictures can’t be shown here/);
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

test('locked: one button, the sentence about the finger until he has unlocked once; of his draft it says nothing, and it is there afterwards', async () => {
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
    assert.doesNotMatch(d.text(), /half a thought|message|box/i);
    await d.click(d.q('[data-novie-unlock]'));
    await d.waitFor(() => d.q('[data-novie-box]'), { what: 'the chat' });
    assert.equal(d.q('[data-novie-box]').value, 'half a thought');
    assert.match(d.q('[data-novie-hello]').textContent, /Hello, Someone\.This is your talk with Novie\. Nothing has been said here yet\./);
    assert.equal(tab.heard(), true);
  });
});

test('what he typed outlives a reload, for his account only, at most a day, and is gone once she has it', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), KEY = 'noevia.v2.novieTab.draft:t1', m = madeUp();
    const stored = () => d.w.localStorage.getItem(KEY), words = () => JSON.parse(stored())?.text ?? null;
    let tab = new NovieTab('u1', m.deps);
    await tab.open();
    assert.equal(stored(), null);
    tab.type('Half a'); tab.type('Half a thought');
    assert.deepEqual([words(), Object.keys(JSON.parse(stored()))], ['Half a thought', ['user', 'text', 'at']]);
    // A reload: the tab before is simply gone.
    tab = new NovieTab('u1', m.deps);
    await tab.open();
    assert.equal(tab.snapshot().draft, 'Half a thought');
    tab.type('');
    assert.equal(stored(), null, 'deleted is deleted');
    // Sent: gone as soon as she has it, not before.
    tab.type('One'); void tab.send(); await tick();
    assert.deepEqual([words(), JSON.parse(stored()).sent.id], ['One', 'id-1']);
    m.say({ event: 'accepted', run: 'r_1' }); await tick();
    assert.equal(stored(), null);
    // The next one waits with her door; what he writes behind it is his alone.
    tab.type('Two'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_2' }); await tick();
    tab.type('Three');
    assert.equal(words(), 'Three');
    const kept = stored();
    // A sign-out, another account, another account's page, a day.
    tab.close();
    assert.equal(stored(), null);
    const { claimDeviceState, clearDeviceState } = await d.ssr('/src/shared/account-device-state.ts');
    d.w.localStorage.setItem(KEY, kept);
    const other = new NovieTab('u2', m.deps);
    assert.equal(other.snapshot().draft, '');
    other.type('x'); other.type('');
    d.w.localStorage.setItem(KEY, kept); claimDeviceState('u2'); assert.equal(stored(), null);
    d.w.localStorage.setItem(KEY, kept); claimDeviceState('u1'); assert.equal(stored(), kept);
    clearDeviceState(); assert.equal(stored(), null);
    d.w.localStorage.setItem(KEY, kept.replace(/"at":\d+/, `"at":${Date.now() - 25 * 3_600_000}`));
    tab = new NovieTab('u1', m.deps);
    assert.deepEqual([tab.snapshot().draft, stored()], ['', null], 'after a day');
    d.w.localStorage.setItem(KEY, '{"user":"u1","text":7}');
    tab = new NovieTab('u1', m.deps);
    assert.equal(tab.snapshot().draft, '');
    other.close(); tab.close();
  });
});

test('a draft that has no room, or is longer than anything she takes, leaves no older one to come back after a reload', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), { MOST_DRAFT } = await d.ssr('/src/shared/novie-hints.ts'), KEY = 'noevia.v2.novieTab.draft:t1', m = madeUp();
    const stored = () => d.w.localStorage.getItem(KEY), again = () => new NovieTab('u1', m.deps).snapshot().draft;
    const tab = new NovieTab('u1', m.deps);
    await tab.open();
    tab.type('Old'); assert.equal(again(), 'Old');
    tab.type('x'.repeat(MOST_DRAFT)); assert.equal(again().length, MOST_DRAFT);
    tab.type('x'.repeat(MOST_DRAFT + 1)); assert.deepEqual([stored(), again()], [null, '']);
    tab.type('Old');
    // The browser has room for ten letters more, and that only once.
    const proto = Object.getPrototypeOf(d.w.localStorage), real = proto.setItem;
    proto.setItem = function (k, v) { if (String(v).includes('no room')) throw new Error('QuotaExceededError'); real.call(this, k, v); };
    try {
      tab.type('Old, and for this there is no room');
      assert.equal(stored(), null, 'the older words must not come back');
      assert.equal(tab.snapshot().draft, 'Old, and for this there is no room', 'the box has them all the same');
      tab.type('Short'); assert.equal(again(), 'Short');
    } finally { proto.setItem = real; }
    tab.close();
  });
});

test('a message of which nobody knows keeps its number over a second reload too, and one that came back without a reload as well', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d), stored = () => JSON.parse(d.w.localStorage.getItem('noevia.v2.novieTab.draft:t1'));
    for (const how of ['reloaded twice', 'the line broke, then a reload']) {
      const m = madeUp(); let tab = new NovieTab('u1', m.deps);
      await tab.open(); tab.type('One'); void tab.send(); await tick();
      const { message_id: number } = sent(m)[0], { since } = stored().sent;
      if (how === 'reloaded twice') { tab = new NovieTab('u1', m.deps); await tab.open(); await tick(); } else { m.cut(); await tick(10); }
      assert.equal(tab.snapshot().draft, 'One', how);
      tab.type('One\n\nand more'); // anything that writes it down again
      tab.type('Something else'); assert.equal(stored().sent, undefined, `${how}: other words are another message`); tab.type('One\n\nand more');
      assert.deepEqual(stored().sent, { id: number, text: 'One', since }, how);
      tab = new NovieTab('u1', m.deps); await tab.open(); await tick();
      tab.type('One'); void tab.send(); await tick();
      assert.equal(sent(m).at(-1).message_id, number, how);
      tab.close();
    }
  });
});

/** Several tabs of his: `open` are those whose page is there. */
const withTabs = (fn) => withDom(server, {}, async (d) => {
  const open = new Set(['t1']), kept = (tab) => JSON.parse(d.w.localStorage.getItem(`noevia.v2.novieTab.draft:${tab}`));
  Object.defineProperty(globalThis.navigator, 'locks', { configurable: true, value: { query: async () => ({ held: [...open].map((t) => ({ name: `noevia.v2.novieTab.draft:${t}` })) }) } });
  const NovieTab = await load(d);
  /** The page of this tab, new or loaded again. */
  const at = async (name, more = {}) => { const m = madeUp(true); m.deps.tab = () => name; Object.assign(m.she, more); open.add(name); const tab = new NovieTab('u1', m.deps); await tick(); await tab.open(); await tick(); return { m, tab, box: () => tab.snapshot().draft }; };
  try { await fn({ d, open, kept, at }); } finally { delete globalThis.navigator.locks; }
});

test('two tabs of his: each has a draft of its own; whatever is typed, sent, loaded again or closed in one, the other keeps its words', async () => {
  await withTabs(async ({ kept, at }) => {
    let one = await at('t1'); one.tab.type('My long message');
    const two = await at('t2');
    assert.deepEqual([two.box(), two.tab.snapshot().note], ['', null], 'it says nothing of the other one');
    two.tab.type('One'); void two.tab.send(); await tick(); one.tab.type('My longer message');
    two.m.say({ event: 'accepted', run: 'r_1' }); await tick();
    assert.deepEqual([one.box(), two.box(), kept('t1').text, kept('t2')], ['My longer message', '', 'My longer message', null], 'she has that one');
    // Loaded again while the other one is open: a plain reload loses nothing, and nothing changes places.
    one = await at('t1'); assert.deepEqual([one.box(), two.box()], ['My longer message', '']);
    two.tab.type('Two'); const again = await at('t2'); assert.deepEqual([again.box(), one.box()], ['Two', 'My longer message']);
    // What he sends here is never typed into the other one.
    void one.tab.send(); await tick(); one.m.say({ event: 'accepted', run: 'r_2' }); await tick();
    assert.deepEqual([one.box(), again.box(), kept('t1'), kept('t2').text], ['', 'Two', null, 'Two']);
    again.tab.close(); assert.equal(kept('t2'), null);
  });
});

test('a tab that is gone leaves its draft to the next new one, the newest first; never over anything in the box, and never one of a tab that is open', async () => {
  await withTabs(async ({ d, open, kept, at }) => {
    const one = await at('t1'), two = await at('t2');
    one.tab.type('Pay the bill'); await new Promise((r) => setTimeout(r, 5)); two.tab.type('Call him'); void two.tab.send(); await tick();
    const { id } = kept('t2').sent;
    assert.equal((await at('t3')).box(), '', 'both are open');
    open.delete('t1'); open.delete('t2');
    // He was quicker than the browser: his words stay, and what was left waits for the next one.
    const m = madeUp(true); m.deps.tab = () => 't4'; open.add('t4');
    const four = new (await load(d))('u1', m.deps); four.type('New words'); await tick(10);
    assert.deepEqual([four.snapshot().draft, kept('t1').text, kept('t2').text], ['New words', 'Pay the bill', 'Call him']);
    // Its number comes along, so it can't be said twice.
    const five = await at('t5'); assert.deepEqual([five.box(), kept('t5').sent.id, kept('t2')], ['Call him', id, null]);
    // And here she has it by now.
    five.tab.type(''); open.delete('t5'); two.tab.type(''); d.w.localStorage.setItem('noevia.v2.novieTab.draft:t2', JSON.stringify({ user: 'u1', text: 'Call him', at: Date.now(), sent: { id: 'id-7', text: 'Call him', since: Date.now() } }));
    const six = await at('t6', { messages: [line('m_1', 'him', 'Call him'), line('m_2', 'novie', 'I will.')] });
    assert.deepEqual([six.box(), kept('t6'), kept('t2')], ['', null, null]);
    assert.equal((await at('t7')).box(), 'Pay the bill', 'the older one after it');
    // The browser is slow to say which tabs are open, and the page is there by then.
    d.w.localStorage.setItem('noevia.v2.novieTab.draft:t2', JSON.stringify({ user: 'u1', text: 'Call him', at: Date.now(), sent: { id: 'id-7', text: 'Call him', since: Date.now() } }));
    const locks = globalThis.navigator.locks, slow = held(() => ({ held: [...open].map((t) => ({ name: `noevia.v2.novieTab.draft:${t}` })) })); locks.query = slow.answer; // t4 is still open: two drafts of the same millisecond would have no newest
    const late = await at('t9', { messages: [line('m_1', 'him', 'Call him'), line('m_2', 'novie', 'I will.')] });
    assert.deepEqual([late.tab.snapshot().at, late.box()], ['open', '']);
    slow.go(); await tick(10); assert.deepEqual([late.box(), kept('t9'), kept('t2')], ['', null, null], 'she has it, so it leaves the box at once');
    for (const k of Object.keys(d.w.localStorage)) if (k.startsWith('noevia.v2.novieTab.draft:')) d.w.localStorage.removeItem(k);
    locks.query = async () => ({ held: [] });
    // Another account's, or one from the day before yesterday, is no draft of his.
    for (const [k, more] of [['a', { user: 'u2' }], ['b', { at: Date.now() - 25 * 3_600_000 }]]) d.w.localStorage.setItem(`noevia.v2.novieTab.draft:${k}`, JSON.stringify({ user: 'u1', text: 'Not this', at: Date.now(), ...more }));
    assert.deepEqual([(await at('t8')).box(), kept('a'), kept('b')], ['', null, null]);
  });
});

test('the name of a tab: the same after a reload, another one in a tab he duplicates, and a lock of that name while the page is there', async () => {
  await withDom(server, {}, async (d) => {
    const asked = []; Object.defineProperty(globalThis.navigator, 'locks', { configurable: true, value: { request: (n) => { asked.push(n); return Promise.reject(new Error('SecurityError')); } } });
    try {
      const KEY = 'noevia.v2.novieTab.tab'; d.w.sessionStorage.setItem(KEY, 'abcdefgh123');
      const { thisTab } = await d.ssr('/src/shared/novie-hints.ts'), name = thisTab(), there = () => d.w.sessionStorage.getItem(KEY), says = (what) => d.w.dispatchEvent(new d.w.Event(what));
      assert.deepEqual([name, thisTab()], ['abcdefgh123', name], 'as before the reload');
      assert.deepEqual([there(), asked], [null, [`noevia.v2.novieTab.draft:${name}`]], 'a copy of this tab finds no name');
      says('pagehide'); assert.equal(there(), name, 'the page is going: the next one here has it');
      says('pageshow'); assert.equal(there(), null, 'back again');
    } finally { delete globalThis.navigator.locks; }
  });
});

test('a reload while nobody knows whether his message has arrived: she never reads it twice, and it is never lost', async () => {
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const where of ['nowhere', 'nowhere, and the same words from yesterday', 'read', 'waits']) {
      const m = madeUp();
      m.she.messages = [{ ...line('m_0', 'him', 'One'), at: new Date(Date.now() - 86_400_000).toISOString() }].slice(where === 'nowhere' ? 1 : 0);
      let tab = new NovieTab('u1', m.deps);
      await tab.open();
      tab.type('One'); void tab.send(); await tick();
      tab.type('and more');
      const { message_id: number } = sent(m)[0];
      // The page is loaded again before a word has come.
      if (where === 'read') m.she.messages.push(line('m_1', 'him', 'One'), line('m_2', 'novie', 'First.'));
      if (where === 'waits') Object.assign(m.she, { runs: ['r_0', 'r_1'], novie: 'answering', waiting: [{ run: 'r_1', message_id: number, since: Date.now(), why: 'behind', text: 'One', cut: false }] });
      tab = new NovieTab('u1', m.deps);
      assert.equal(tab.snapshot().draft, 'One\n\nand more');
      await tab.open(); await tick();
      const there = where === 'read' || where === 'waits';
      assert.deepEqual([tab.snapshot().draft, waits(tab)], [there ? 'and more' : 'One\n\nand more', where === 'waits' ? ['One r_1'] : []], where);
      if (!there) {
        // Only that one, once more: under its number.
        tab.type('One'); void tab.send(); await tick();
        assert.equal(sent(m)[1].message_id, number, where);
      }
      tab.close();
    }
  });
});

test('nothing she says is written down, and nothing he says once she has it', async () => {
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

test('he comes back to the app on another page than hers: she is asked at once, and only once; not while the page is hidden', async () => {
  const she = { answer: (p) => (p === '/status' ? { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null } : { messages: [], older: null }) };
  await withDom(server, { handler: accountServer(she) }, async (d) => {
    const { novieTabOf } = await d.ssr('/src/v2/data/novie-tab.ts'), tab = novieTabOf('u1');
    const asked = () => d.requests.filter((r) => r.url.startsWith('/api/novie-tab/status')).length;
    const seen = (as) => Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, value: as });
    const comes = async (as) => { seen(as); d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); await tick(); };
    seen('visible'); await tab.open(); await tick();
    const was = asked(); assert.ok(was);
    await comes('hidden'); assert.equal(asked(), was);
    await comes('visible'); assert.equal(asked(), was + 1);
    (await d.ssr('/src/v2/data/streaming-state.ts')).clearChatStreams();
    await comes('visible'); assert.equal(asked(), was + 1, 'signed out');
  });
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
  assert.deepEqual(users, ['v2/data/novie-files.ts', 'v2/data/novie-tab.ts', 'v2/data/novie-things.ts', 'v2/surfaces/NovieChat.tsx', 'v2/surfaces/NoviePictures.tsx']);
});

/** She writes first: the words stand in the history, and the status names the newest. */
/** The mark of the n-th one, and when that was: her door tells the time to the second. */
const BEGAN = Math.floor(Date.now() / 1000) * 1000 - 60_000;
const mark = (n) => String(BEGAN + n * 5000 + 372);
const wrote = (m, n, text = `Hers ${n}`, more = {}) => { const id = `m_b${n}`; m.she.messages = [...m.she.messages, { ...line(id, 'novie', text), at: new Date(BEGAN + n * 5000).toISOString(), began: true, ...more }]; m.she.began = { message: id, at: new Date(BEGAN + n * 5000).toISOString(), mark: mark(n), seen: false }; m.she.chat = 't_1'; };
/** What her door was told he has seen. The very first moment tells nothing: with it the page asks how far that is. */
const toldSeen = (m) => m.asked.filter((a) => a.p === '/seen' && a.body.mark !== '0000000000001').map((a) => a.body);
const unread = (tab) => tab.snapshot().unread;

test('she writes first: two of them come before him together, and her door is told of both at once, not only with the next look', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now;
    m.she.messages = many(100, 104); m.she.began = null; m.she.chat = 't_1';
    const tab = new (await load(d))('u1', m.deps), look = async () => { clock.now += 25_000; await tab.look(); await tick(); };
    await tab.open(); wrote(m, 1); await look(); wrote(m, 2); await look();
    assert.deepEqual(unread(tab), ['m_b1', 'm_b2']);
    tab.saw('m_b1'); tab.saw('m_b2'); await tick(); await tick();
    assert.deepEqual([unread(tab), toldSeen(m).map((x) => x.mark)], [[], [mark(1), mark(2)]]);
    // Her door's clock is behind: it takes less than it was told, and is not asked again and again.
    wrote(m, 3); await look(); let asked = 0; m.she.answer['/seen'] = () => ((asked += 1) > 9 ? refuse('door_failed') : new Response(JSON.stringify({ mark: mark(2) }), { status: 200 })); tab.saw('m_b3'); await tick(); await tick();
    assert.equal(asked, 1);
    tab.close();
  });
});

test('she writes first: it is there with the next look, unread until he has seen it, and her door is told once, with the mark and the chat', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now;
    let shown = true; m.deps.visible = () => shown;
    m.she.messages = many(100, 104); m.she.began = null; m.she.chat = 't_1';
    const tab = new (await load(d))('u1', m.deps), look = async () => { clock.now += 25_000; await tab.look(); await tick(); };
    await tab.open();
    assert.deepEqual(unread(tab), []);
    wrote(m, 1); await look();
    assert.deepEqual([tab.snapshot().lines.at(-1).text, tab.snapshot().lines.at(-1).began, unread(tab)], ['Hers 1', true, ['m_b1']]);
    shown = false; tab.saw('m_b1'); await tick();
    assert.deepEqual([unread(tab), toldSeen(m)], [['m_b1'], []], 'a page that nobody sees has shown him nothing');
    shown = true; tab.saw('m_b9'); tab.saw('m_b1'); await tick(); tab.saw('m_b1'); await tick();
    assert.deepEqual([unread(tab), toldSeen(m)], [[], [{ mark: mark(1), chat: 't_1' }]]);
    await look(); assert.deepEqual([unread(tab), toldSeen(m).length], [[], 1], 'and not again');
    // Seen on his other device.
    wrote(m, 2); await look(); assert.deepEqual(unread(tab), ['m_b2']);
    m.she.began.seen = true; await look(); assert.deepEqual([unread(tab), toldSeen(m).length], [[], 1]);
    // Nobody can say just now: what the page knows stays. "There is none" is an answer.
    wrote(m, 3); await look(); const { began } = m.she; m.she.began = undefined; await look(); assert.deepEqual(unread(tab), ['m_b3']);
    m.she.began = null; await look(); assert.deepEqual(unread(tab), []); m.she.messages.pop();
    // Seen, and the next one is there before she was asked again: only what is new to her door is told.
    wrote(m, 4); await look(); tab.saw('m_b4'); await tick(); wrote(m, 5); await look();
    assert.deepEqual([unread(tab), toldSeen(m).map((x) => x.mark)], [['m_b5'], [mark(1), mark(4)]]);
    m.she.began.seen = true; await look();
    // He writes to her: her door counts what came before as seen, and so does the page.
    wrote(m, 6); await look(); m.she.began = began; await look(); assert.deepEqual(unread(tab), ['m_b6'], 'an older one says nothing new');
    tab.type('Hello'); void tab.send(); await tick(); assert.deepEqual(unread(tab), ['m_b6'], 'not before she has it');
    m.say({ event: 'accepted', run: 'r_1' }); await tick(); assert.deepEqual(unread(tab), []);
    tab.close();
  });
});

test('two of hers: seen goes up to the last one before the first he has not seen; what does not arrive is told with the next look; locked, nothing is told and nothing said', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now;
    m.she.began = null; m.she.chat = 't_1';
    const tab = new (await load(d))('u1', m.deps), look = async () => { clock.now += 25_000; await tab.look(); await tick(); };
    await tab.open(); wrote(m, 1); await look(); wrote(m, 2); await look();
    assert.deepEqual(unread(tab), ['m_b1', 'm_b2']);
    tab.saw('m_b2'); await tick();
    assert.deepEqual([unread(tab), toldSeen(m)], [['m_b1'], []], 'the one before it he has not seen, and "up to here" would say so');
    m.she.answer['/seen'] = () => refuse('away', 503);
    tab.saw('m_b1'); await tick(); assert.deepEqual([unread(tab), toldSeen(m).map((x) => x.mark)], [[], [mark(2)]]);
    delete m.she.answer['/seen']; await look();
    assert.deepEqual([unread(tab), toldSeen(m).length, m.she.began.seen], [[], 2, true], 'told again, and he sees no mark for it');
    // Another chat is open there now.
    wrote(m, 3); await look(); m.she.answer['/seen'] = () => refuse('not_found'); tab.saw('m_b3'); await tick(); await look();
    // One that the history doesn't have is not looked for again and again.
    delete m.she.answer['/seen']; m.she.began = { message: 'm_gone', at: soon(), mark: mark(9), seen: false };
    const pagesAsked = () => m.asked.filter((a) => a.p.startsWith('/history')).length;
    await look(); const was = pagesAsked(); await look(); await look(); assert.equal(pagesAsked(), was);
    const before = toldSeen(m).length; m.she.unlocked = false; await look();
    assert.deepEqual([tab.snapshot().at, unread(tab)], ['locked', []]);
    tab.saw('m_gone'); await tick(); assert.equal(toldSeen(m).length, before);
    tab.close();
  });
});

test('an answer that was asked for before he saw it brings no mark back: seen here, and seen by writing to her', async () => {
  await withDom(server, {}, async (d) => {
    for (const how of ['seen', 'he writes', 'he writes, and it waits']) {
      const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now;
      m.she.messages = many(100, 104); m.she.began = null; m.she.chat = 't_1';
      const tab = new (await load(d))('u1', m.deps), look = async () => { clock.now += 25_000; await tab.look(); await tick(); };
      await tab.open();
      if (how === 'he writes, and it waits') { m.she.runs = ['r_0']; m.she.novie = 'answering'; }
      wrote(m, 1); await tab.open(); await tick(); assert.deepEqual(unread(tab), ['m_b1'], how);
      const old = m.she.began, slow = held(() => status({ began: old, chat: 't_1', runs: m.she.runs, novie: m.she.novie }));
      m.she.answer['/status'] = slow.answer; const asked = tab.look(); await tick();
      if (how === 'seen') tab.saw('m_b1'); else { tab.type('Hello'); void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_9' }); }
      await tick(); assert.deepEqual(unread(tab), [], how);
      delete m.she.answer['/status']; slow.go(); await asked; await tick(20);
      assert.deepEqual([unread(tab), toldSeen(m).length], [[], how === 'seen' ? 1 : 0], `${how}: the older answer`);
      // A message that doesn't reach her is no word that he has seen anything; and another chat counts for itself.
      if (how === 'seen') { wrote(m, 2); await look(); m.she.send = () => refuse('busy', 503); tab.type('Hello'); await tab.send(); await look(); assert.deepEqual([unread(tab), toldSeen(m).length], [['m_b2'], 1]);
        m.she.chat = 't_2'; m.she.messages = []; m.she.began = null; await look(); wrote(m, 1); m.she.chat = 't_2'; await look(); assert.deepEqual(unread(tab), ['m_b1'], 'another chat'); }
      tab.close();
    }
  });
});

test('two of hers before one look: both count, so a short one does not make a long one before it seen; where he has seen the first elsewhere, only the second is new', async () => {
  await withDom(server, {}, async (d) => {
    for (const upTo of ['0000000000001', mark(1), 'not to be had']) {
      const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now;
      wrote(m, 1, 'A long one.'); wrote(m, 2, 'A short one.');
      m.she.answer['/seen'] = () => (upTo === 'not to be had' ? refuse('away', 503) : new Response(JSON.stringify({ mark: upTo }), { status: 200 }));
      const tab = new (await load(d))('u1', m.deps); await tab.open(); await tick();
      assert.deepEqual([[...unread(tab)].sort(), m.asked.filter((a) => a.p === '/seen').map((a) => a.body)], [upTo === '0000000000001' ? ['m_b1', 'm_b2'] : ['m_b2'], [{ mark: '0000000000001', chat: 't_1' }]], upTo);
      delete m.she.answer['/seen'];
      tab.saw('m_b2'); await tick();
      if (upTo === '0000000000001') { assert.deepEqual([unread(tab), toldSeen(m)], [['m_b1'], []], 'the long one he has not seen'); tab.saw('m_b1'); await tick(); }
      assert.deepEqual([unread(tab), toldSeen(m).map((x) => x.mark)], [[], [mark(2)]], upTo);
      tab.close();
    }
  });
});

test('while her door is asked how far he has seen he sees the first one: it is not new again when the answer comes', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), clock = { now: Date.now() }; m.deps.now = () => clock.now; m.she.began = null; m.she.chat = 't_1';
    const tab = new (await load(d))('u1', m.deps); await tab.open();
    wrote(m, 1); clock.now += 25_000; await tab.look(); await tick(); assert.deepEqual(unread(tab), ['m_b1']);
    const slow = held(() => new Response(JSON.stringify({ mark: '0000000000001' }), { status: 200 }));
    m.she.answer['/seen'] = () => { const { body } = m.asked.at(-1); return body.mark === '0000000000001' ? slow.answer() : new Response(JSON.stringify({ mark: body.mark }), { status: 200 }); };
    wrote(m, 2); clock.now += 25_000; const looks = tab.look(); await tick(10);
    tab.saw('m_b1'); await tick(); assert.deepEqual(unread(tab), []);
    slow.go(); await looks; await tick(10); assert.deepEqual(unread(tab), ['m_b2']);
    tab.close();
  });
});

test('what she begins answers nothing he wrote: a message of his that failed, or that she keeps, says so until she has answered it', async () => {
  const at = (s) => ({ at: new Date(Date.now() + s * 1000).toISOString() });
  await withDom(server, {}, async (d) => {
    const NovieTab = await load(d);
    for (const [code, text, says] of [['model', '', 'novie model'], ['model', 'Half', 'novie Half model'], ['kept', '', 'novie back']]) {
      const m = madeUp(), tab = new NovieTab('u1', m.deps); m.she.began = null; m.she.chat = 't_1';
      await tab.open(); await ends(m, tab, code, text);
      m.she.messages = [{ ...line('m_1', 'him', 'Hello'), ...at(1) }, { ...line('m_b1', 'novie', 'By the way.'), ...at(2), began: true }, ...(text ? [{ ...line('m_2', 'novie', text), ...at(3) }] : [])];
      await tab.open(); await tick();
      assert.deepEqual(texts(tab), ['him Hello', says, 'novie By the way.'], `${code} ${text}`);
      m.she.messages = [...m.she.messages.slice(0, 2), { ...line('m_3', 'novie', 'Hi.'), ...at(4) }];
      await tab.open(); await tick();
      assert.deepEqual(texts(tab), ['him Hello', 'novie By the way.', 'novie Hi.'], `${code} ${text}: answered`);
      tab.close();
    }
  });
});

test('on the page: seen in the very moment in which the page goes is told when he is back; one with only a picture has its words between the marks', async () => {
  await withDom(server, {}, async (d) => {
    const watched = [], before = global.IntersectionObserver, m = madeUp(); let shown = true; m.deps.visible = () => shown;
    wrote(m, 1, '', { pictures: 1 });
    const { tab } = await page(d, m);
    d.w.IntersectionObserver = global.IntersectionObserver = class { constructor(fn) { this.fn = fn; } observe(el) { watched.push([el, this.fn]); } disconnect() {} };
    try {
      wrote(m, 2, 'And this.'); await d.act(async () => { await tab.open(); });
      const el = d.q('[data-line="m_b1"]'), [from, to] = ['start', 'end'].map((x) => el.querySelector(`[data-novie-began-${x}]`)), words = [...el.querySelectorAll('p')].find((p) => /picture/i.test(p.textContent));
      assert.ok(words && from.compareDocumentPosition(words) & 4 && words.compareDocumentPosition(to) & 4, 'something stands between them that can be covered');
      shown = false;
      await d.act(async () => { for (const [x, fn] of watched) if (d.q('[data-line="m_b2"]').contains(x)) fn([{ isIntersecting: true }]); await tick(); });
      assert.ok(d.q('[data-line="m_b2"] [data-novie-new]'), 'nobody has seen it');
      shown = true;
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); await tick(); });
      assert.ok(!d.q('[data-line="m_b2"] [data-novie-new]'), 'told now');
    } finally { global.IntersectionObserver = before; }
    const { NovieSign, NovieSays } = await d.ssr('/src/v2/components/NovieSign.tsx'), { tellHer } = await d.ssr('/src/v2/data/novie-mood.ts');
    await d.mount(d.React.createElement('div', null, d.React.createElement(NovieSign), d.React.createElement(NovieSays)));
    await d.act(async () => { tellHer({ at: 'open', mood: null, working: false, running: false, asleepOver: false, wrote: true, stop: null }); });
    assert.ok(d.q('[data-novie-wrote]')); assert.equal(d.text(), ', has written to you', 'nobody knows how she is, and the dot is said all the same');
    tab.close();
  });
});

test('on the page: a dot beside it and a word for a screen reader, its time above it, and it goes when its beginning and its end were in view; the sign in the menus says it too', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = [line('m_1', 'him', 'Hello'), line('m_2', 'novie', 'Hi.')]; wrote(m, 1, 'Bertha has **her first bud**.');
    const { NovieSign, NovieSays } = await d.ssr('/src/v2/components/NovieSign.tsx');
    const { tab } = await page(d, m);
    const dot = () => d.q('[data-novie-new]'), of = (x) => d.q(`[data-novie-began-${x}]`);
    assert.ok(dot().closest('[data-novie-began]').textContent.includes('Bertha has her first bud.'));
    assert.match(dot().textContent, /^New$/);
    assert.equal(d.q('[data-novie-wrote-said]').textContent, 'Novie has written to you.');
    assert.equal(d.qa('[data-novie-began]').length, 1);
    assert.match(d.q('[data-novie-began]').previousElementSibling.textContent, /^Today, /, 'when that was');
    assert.ok(of('start').compareDocumentPosition(of('end')) & 4);
    assert.deepEqual(toldSeen(m), []);
    const words = d.q('[data-novie-began] strong');
    await d.act(async () => { tab.saw('m_b1'); await tick(); });
    assert.deepEqual([dot(), d.q('[data-novie-wrote-said]').textContent, toldSeen(m).length], [null, '', 1]);
    assert.equal(d.q('[data-novie-began] strong'), words, 'nothing is drawn anew when the dot goes');
    wrote(m, 2); await d.act(async () => { await tab.open(); });
    await d.mount(d.React.createElement('div', null, d.React.createElement(NovieSign), d.React.createElement(NovieSays)));
    assert.ok(d.q('[data-novie-wrote]')); assert.equal(d.text(), ', awake, has written to you');
    await d.act(async () => { tab.saw('m_b2'); await tick(); });
    assert.equal(d.q('[data-novie-wrote]'), null); assert.equal(d.text(), ', awake');
    tab.close();
  });
});

test('review #4921: only the line broke, and she is away until later: looked for a few times with growing gaps, never without a pause, then said to be gone', async () => {
  // (Asleep she is asked once when she wakes, as before.)
  for (const mood of ['away']) await withDom(server, {}, async (d) => {
    const m = madeUp(); let clock = Date.now(); m.deps.now = () => clock;
    const { tab } = await page(d, m);
    tab.type('Are you there?');
    Object.assign(m.she, { novie: mood, wakes: new Date(clock + 2 * 3_600_000).toISOString() });
    await d.act(async () => { void tab.send(); await tick(); m.say({ event: 'accepted', run: 'r_b1' }, { event: 'reply', run: 'r_b1', result: 'failed', code: 'away', text: '' }, { event: 'end' }); m.cut(); await tick(); });
    const gaps = [];
    for (let n = 0; n < 30 && !d.q('[data-novie-failed="gone"]'); n += 1) { const [ms] = m.waiting(); assert.ok(ms !== undefined, `${mood}: something is waited for`); gaps.push(ms); clock += ms; await d.act(async () => { await m.next(ms); }); }
    assert.ok(d.q('[data-novie-failed="gone"]'), `${mood}: it ends (${gaps})`);
    assert.ok(gaps.length <= 13 && gaps.filter((ms) => ms < 1000).length <= 1, `${mood}: with pauses (${gaps})`);
    assert.ok(m.waiting().every((ms) => ms > 60_000), `${mood}: then only her return is waited for (${m.waiting()})`);
  });
});

test('pictures: small in the talk, large at a press, to save under a plain name; what can\'t be fetched is asked for once more and then said', async () => {
  const pic = (n, type = 'image/png') => ({ picture: `p_${n}`, type, size: 100 });
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    m.she.messages = [
      { ...line('m_1', 'him', 'Look'), at: '2026-12-24T10:00:00Z', pictures: 1, shown: [pic(1, 'image/jpeg')] },
      { ...line('m_2', 'novie', 'Two lemons.'), at: '2026-12-24T10:01:00Z', pictures: 3, shown: [pic(2), pic(3, 'image/webp'), { picture: 'p_bad', type: 'image/svg+xml', size: 1 }, 'x', null] },
      { ...line('m_3', 'novie', ''), pictures: 1, shown: [pic(4, 'image/gif')] }];
    await page(d, m);
    const all = d.qa('[data-novie-picture] img').map((i) => i.getAttribute('src'));
    assert.deepEqual(all, [1, 2, 3, 4].map((n) => `/api/novie-tab/picture?picture=p_${n}`), 'only the four kinds, only from this app');
    assert.match(d.text(), /1 picture can’t be shown here/, 'the third of hers is told');
    assert.deepEqual(d.qa('button[data-novie-picture]').map((b) => b.getAttribute('aria-label')), ['Open large: Your picture', 'Open large: A picture from Novie, 1 of 2', 'Open large: A picture from Novie, 2 of 2', 'Open large: A picture from Novie']);
    await d.click(d.qa('button[data-novie-picture]')[2]);
    const large = await d.waitFor(() => d.q('[data-novie-large]')), save = large.querySelector('a[download]');
    assert.deepEqual([large.querySelector('img').getAttribute('src'), save.getAttribute('download'), save.getAttribute('href')], ['/api/novie-tab/picture?picture=p_3', 'novie-2026-12-24-2.webp', '/api/novie-tab/picture?picture=p_3']);
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); }); await d.waitFor(() => !d.q('[data-novie-large]'));
    // Gone: the history is read again once, the picture asked for once more, and then it is said. Nothing goes on asking.
    const reads = () => m.asked.filter((x) => /^\/history/.test(x.p)).length, before = reads(), broken = async () => { const i = d.qa('[data-novie-picture] img').at(-1); await d.act(async () => { i.dispatchEvent(new d.w.Event('error')); await tick(20); }); };
    await broken(); assert.equal(d.qa('[data-novie-picture] img').length, 4, 'once more'); const after = reads(); assert.ok(after > before, 'the history was looked at');
    await broken(); assert.match(d.q('[data-novie-picture=gone]').textContent, /There was a picture here/); await d.settle(60); assert.equal(reads(), after);
  });
  // Nine at once are one look at the history, and none is asked for again before it is there.
  await withDom(server, {}, async (d) => {
    const m = madeUp(); m.she.messages = [{ ...line('m_1', 'him', ''), pictures: 1, shown: [pic(0)] }, { ...line('m_2', 'novie', 'Nine.'), pictures: 9, shown: Array.from({ length: 9 }, (_, i) => pic(i + 1)) }];
    await page(d, m); assert.equal(d.q('[data-line=m_1]').hasAttribute('data-novie-pictures'), true, 'his picture without a word keeps the place of its message');
    const n = m.asked.length, keys = () => d.qa('[data-novie-picture] img'), first = keys(); const wait = held(() => status()); m.she.answer['/status'] = wait.answer;
    await d.act(async () => { for (const i of first) i.dispatchEvent(new d.w.Event('error')); await tick(20); });
    assert.equal(m.asked.slice(n).filter((x) => x.p === '/status').length, 1); assert.ok(keys().every((i, k) => i === first[k]), 'they wait');
    delete m.she.answer['/status']; await d.act(async () => { wait.go(); await tick(30); }); assert.ok(keys().length === 10 && keys().every((i, k) => i !== first[k]), 'then each is asked for once more');
  });
  // An answer that has just come, and one of an older server that only counts.
  await withDom(server, {}, async (d) => {
    const m = madeUp(); const { tab } = await page(d, m);
    await d.act(async () => { tab.type('Draw'); void tab.send(); await tick(); });
    await d.act(async () => { m.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Here.', cut: false, pictures: 1, shown: [pic(9)] }, { event: 'end' }); m.cut(); await tick(20); });
    assert.equal(d.q('[data-novie-picture] img').getAttribute('src'), '/api/novie-tab/picture?picture=p_9');
  });
});

function fakeFiles(over = {}) {
  const calls = { uploads: [], dropped: [], jpegs: 0 };
  let n = 0;
  const deps = {
    upload: async (blob, said, progress) => { calls.uploads.push({ size: blob.size, said }); progress(0.5); return `f_${n += 1}`; },
    toJpeg: async (blob) => { calls.jpegs += 1; return new Blob([blob], { type: 'image/jpeg' }); },
    preview: async () => 'data:image/jpeg;base64,AAAA',
    sha256: async () => 'a'.repeat(64),
    drop: async (ids) => { calls.dropped.push(...ids); },
    uuid: () => `fk-${n += 1}`,
    rest: async () => {},
    ...over,
  };
  return { deps, calls };
}

test('files: without files:true in status there is no plus, no file input, and paste/drop do nothing', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), ff = fakeFiles();
    m.deps.files = ff.deps;
    const { tab } = await page(d, m);
    assert.equal(tab.snapshot().takesFiles, false);
    assert.equal(d.q('[data-novie-plus]'), null);
    assert.equal(d.q('[data-novie-files]'), null);
    // Switching from a door with files to one without clears pending files and hides `+`.
    m.she.files = true;
    const prevFetch = m.deps.fetch;
    m.deps.fetch = async (url, init) => {
      if (url.endsWith('/status')) return new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, files: true }), { status: 200 });
      return prevFetch(url, init);
    };
    await d.act(async () => { await tab.look(); });
    assert.ok(d.q('[data-novie-plus]'));
    await d.act(async () => { tab.files.add([new File(['abc'], 'note.txt', { type: 'text/plain' })]); await tick(); });
    assert.equal(tab.snapshot().files.length, 1);
    m.deps.fetch = prevFetch;
    await d.act(async () => { await tab.look(); });
    assert.equal(tab.snapshot().takesFiles, false);
    assert.equal(tab.snapshot().files.length, 0);
    assert.equal(d.q('[data-novie-plus]'), null);
    tab.close();
  });
});

test('files: limits, HEIC conversion/failure, retry, drop, reload persistence, and send without words', async () => {
  await withDom(server, {}, async (d) => {
    const { keptFiles, claimNovieHints, clearNovieHints } = await d.ssr('/src/shared/novie-hints.ts');
    clearNovieHints();
    let failNext = null;
    const ff = fakeFiles({
      upload: async (blob, said, progress) => {
        ff.calls.uploads.push({ size: blob.size, said });
        progress(0.5);
        if (failNext) { const err = Object.assign(new Error(failNext), { code: failNext }); failNext = null; throw err; }
        return `f_${ff.calls.uploads.length}`;
      },
    });
    const m = madeUp();
    m.deps.files = ff.deps;
    const prevFetch = m.deps.fetch;
    m.deps.fetch = async (url, init) => {
      if (url.endsWith('/status')) return new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, files: true }), { status: 200 });
      return prevFetch(url, init);
    };
    const NovieTab = await load(d);
    const tab = new NovieTab('u1', m.deps);
    await tab.open();
    assert.equal(tab.snapshot().takesFiles, true);

    // Empty file and >25 MB file are refused locally without uploading.
    const huge = new File(['x'], 'huge.bin');
    Object.defineProperty(huge, 'size', { value: 26 * 1024 * 1024 });
    tab.files.add([new File([], 'empty.txt', { type: 'text/plain' })]);
    tab.files.add([huge]);
    await tick();
    assert.equal(tab.snapshot().files.find((f) => f.name === 'empty.txt').why, 'empty');
    assert.equal(tab.snapshot().files.find((f) => f.name === 'huge.bin').why, 'too_large');
    assert.equal(ff.calls.uploads.length, 0);
    for (const f of [...tab.snapshot().files]) tab.files.remove(f.key);

    // HEIC converts to JPEG where browser can.
    tab.files.add([new File(['heicbytes'], 'photo.HEIC', { type: 'image/heic' })]);
    await tick();
    assert.equal(ff.calls.jpegs, 1);
    assert.equal(tab.snapshot().files[0].name, 'photo.jpg');
    assert.ok(tab.snapshot().files[0].id);

    // Retry once on file_broken succeeds automatically; remove calls drop.
    failNext = 'file_broken';
    tab.files.add([new File(['data'], 'doc.pdf', { type: 'application/pdf' })]);
    await tick();
    assert.equal(tab.snapshot().files.length, 2);
    assert.ok(tab.snapshot().files[1].id);
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 2);

    // Another account wipes kept files; same account keeps them across reload.
    claimNovieHints('u1');
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 2);
    tab.files.remove(tab.snapshot().files[1].key);
    await tick();
    assert.deepEqual(ff.calls.dropped, ['f_3']);
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 1);

    // Send with no words (picture only).
    const sending = tab.send();
    await tick();
    assert.deepEqual(sent(m), [{ message_id: 'id-1', text: '', files: ['f_1'] }]);
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 0);
    m.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'completed', text: 'Got it.', cut: false, pictures: 0, shown: [] }, { event: 'end' });
    m.cut();
    await sending;

    // HEIC conversion failure reports `heic`.
    const badHeic = fakeFiles({ toJpeg: async () => { throw new Error('unsupported'); } });
    const m2 = madeUp();
    m2.deps.files = badHeic.deps;
    const t2 = new NovieTab('u2', m2.deps);
    t2.files.add([new File(['heic'], 'pic.heic', { type: 'image/heic' })]);
    await tick();
    assert.equal(t2.snapshot().files[0].why, 'heic');
    assert.equal(badHeic.calls.uploads.length, 0);

    // 10-file cap.
    const t3 = new NovieTab('u3', m.deps);
    assert.equal(t3.files.add(Array.from({ length: 12 }, (_, i) => new File(['x'], `f${i}.txt`))), false);
    assert.equal(t3.snapshot().files.length, 10);
    t3.close();
    t2.close();
    tab.close();
    claimNovieHints('someone-else');
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 0);
  });
});

test('files: two tabs keep separate file lists; closing or sending in one never drops or sends the other’s files', async () => {
  await withTabs(async ({ d, open, at }) => {
    const { keptFiles, clearNovieHints } = await d.ssr('/src/shared/novie-hints.ts');
    clearNovieHints();
    const makeFiles = () => {
      let n = 0;
      return fakeFiles({ upload: async () => `f_${++n}` });
    };
    const fa = makeFiles(), fb = makeFiles();
    const a = await at('t1');
    // Re-open with per-tab file deps.
    a.tab.close();
    const NovieTab = await load(d);
    const ma = madeUp(true), mb = madeUp(true), mc = madeUp(true);
    ma.deps.tab = () => 't1'; ma.deps.files = fa.deps;
    mb.deps.tab = () => 't2'; mb.deps.files = fb.deps;
    mc.deps.tab = () => 't3'; mc.deps.files = makeFiles().deps;
    for (const mm of [ma, mb, mc]) {
      const prev = mm.deps.fetch;
      mm.deps.fetch = async (url, init) => (url.endsWith('/status')
        ? new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, files: true }), { status: 200 })
        : prev(url, init));
    }
    const tabA = new NovieTab('u1', ma.deps); await tabA.open();
    tabA.files.add([new File(['secret'], 'secret.pdf', { type: 'application/pdf' })]);
    await tick();
    assert.deepEqual(tabA.snapshot().files.map((f) => f.id), ['f_1']);

    // Tab B opens while Tab A is open: must NOT see, steal, drop, or send Tab A's file.
    const tabB = new NovieTab('u1', mb.deps); await tabB.open(); await tick();
    assert.deepEqual(tabB.snapshot().files, [], 'Tab B must not steal Tab A’s uploaded file');
    tabB.files.add([new File(['other'], 'other.pdf', { type: 'application/pdf' })]);
    await tick();
    assert.deepEqual(tabB.snapshot().files.map((f) => f.name), ['other.pdf']);
    tabB.files.remove(tabB.snapshot().files[0].key);
    await tick();
    assert.deepEqual(fb.calls.dropped, ['f_1'], 'Tab B only drops its own file');
    assert.deepEqual(tabA.snapshot().files.map((f) => f.id), ['f_1'], 'Tab A keeps its file ready');
    tabB.type('Hello from B');
    const sendingB = tabB.send(); await tick();
    assert.deepEqual(sent(mb), [{ message_id: 'id-1', text: 'Hello from B' }], 'Tab B sends no file from Tab A');
    mb.say({ event: 'accepted', run: 'r_1' }, { event: 'reply', run: 'r_1', result: 'completed', text: 'Hi.', cut: false, pictures: 0, shown: [] }, { event: 'end' });
    mb.cut();
    await sendingB;

    // Tab A reloads with the same tab name: restores its own file.
    const tabA2 = new NovieTab('u1', ma.deps); await tabA2.open();
    assert.deepEqual(tabA2.snapshot().files.map((f) => f.id), ['f_1'], 'Tab A keeps its file across reload');
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 1);
    assert.equal(keptFiles('u1', 't2', Date.now()).length, 0);

    // Tab A closes (lock released); a new Tab C picks up Tab A’s left file.
    open.delete('t1');
    const tabC = new NovieTab('u1', mc.deps); await tabC.open(); await tick(10);
    assert.deepEqual(tabC.snapshot().files.map((f) => f.id), ['f_1'], 'closed tab leaves its file to the next empty tab');
    assert.equal(keptFiles('u1', 't1', Date.now()).length, 0);
    assert.equal(keptFiles('u1', 't3', Date.now()).length, 1);

    // Without Web Locks, a second tab never steals another tab’s files.
    const savedLocks = globalThis.navigator.locks;
    delete globalThis.navigator.locks;
    try {
      const md = madeUp(true); md.deps.tab = () => 't4'; md.deps.files = makeFiles().deps;
      const tabD = new NovieTab('u1', md.deps); await tabD.open(); await tick(10);
      assert.deepEqual(tabD.snapshot().files, [], 'without Web Locks, never steal another tab’s files');
      assert.equal(keptFiles('u1', 't3', Date.now()).length, 1);
      tabD.close();
    } finally {
      Object.defineProperty(globalThis.navigator, 'locks', { configurable: true, value: savedLocks });
    }

    tabC.close(); tabA2.close(); tabB.close();
  });
});

test('files: filenames are cleaned and shortened (including HEIC -> .jpg)', async () => {
  await withDom(server, {}, async (d) => {
    const { clearNovieHints } = await d.ssr('/src/shared/novie-hints.ts');
    clearNovieHints();
    const sentNames = [];
    const ff = fakeFiles({
      toJpeg: async () => new Blob(['jpeg'], { type: 'image/jpeg' }),
      upload: async (_blob, said) => {
        const params = new URLSearchParams(said);
        sentNames.push(params.get('name'));
        return `f_${sentNames.length}`;
      },
    });
    const m = madeUp();
    m.deps.files = ff.deps;
    const prevFetch = m.deps.fetch;
    m.deps.fetch = async (url, init) => (url.endsWith('/status')
      ? new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, files: true }), { status: 200 })
      : prevFetch(url, init));
    const NovieTab = await load(d);
    const tab = new NovieTab('u1', m.deps); await tab.open();

    // 252-char extensionless HEIC becomes <= 255 chars ending in .jpg.
    const longHeic = new File(['heic'], 'a'.repeat(252), { type: 'image/heic' });
    // Hostile path separators, .., bidi override, invisible char, line separator.
    const hostile = new File(['x'], '../../dir\\sub/re..port\u{202e}\u{200b}\u{2028}.pdf', { type: 'application/pdf' });
    // 300-char .pdf preserves extension within 255 chars.
    const longPdf = new File(['x'], `${'b'.repeat(300)}.pdf`, { type: 'application/pdf' });
    tab.files.add([longHeic, hostile, longPdf]);
    await tick();

    assert.equal(sentNames.length, 3);
    assert.ok(Array.from(sentNames[0]).length <= 255 && sentNames[0].endsWith('.jpg'), `heic name len=${Array.from(sentNames[0]).length} name=${sentNames[0]}`);
    assert.equal(sentNames[1], 're.port.pdf');
    assert.ok(!/[\\/]|\.\.|[\u{202e}\u{200b}\u{2028}]/u.test(sentNames[1]));
    assert.ok(Array.from(sentNames[2]).length <= 255 && sentNames[2].endsWith('.pdf'), `pdf name len=${Array.from(sentNames[2]).length}`);
    tab.close();
  });
});

test('files: bad_request is wrong, not too_old', async () => {
  await withDom(server, {}, async (d) => {
    const { clearNovieHints } = await d.ssr('/src/shared/novie-hints.ts');
    clearNovieHints();
    const bad = fakeFiles({
      upload: async () => { throw Object.assign(new Error('bad'), { code: 'bad_request' }); },
    });
    const m2 = madeUp();
    m2.deps.files = bad.deps;
    const NovieTab = await load(d);
    const t2 = new NovieTab('u1', m2.deps);
    t2.files.add([new File(['x'], 'note.txt', { type: 'text/plain' })]);
    await tick();
    assert.equal(t2.snapshot().files[0].why, 'wrong');
    t2.close();
  });
});

test('files: door restart (not_found) keeps his words and names files to choose again, and tellNow is ignored with files', async () => {
  await withDom(server, {}, async (d) => {
    const { clearNovieHints } = await d.ssr('/src/shared/novie-hints.ts');
    clearNovieHints();
    const m = madeUp(), ff = fakeFiles();
    m.deps.files = ff.deps;
    const prevFetch = m.deps.fetch;
    m.deps.fetch = async (url, init) => {
      if (url.endsWith('/status')) return new Response(JSON.stringify({ unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null, files: true, steer: true }), { status: 200 });
      return prevFetch(url, init);
    };
    const NovieTab = await load(d);
    const tab = new NovieTab('u1', m.deps);
    await tab.open();
    // Simulate a file restored from before a reload (no local blob).
    tab.files.restore([{ file: 'f_old', name: 'tax.pdf', size: 100 }]);
    tab.type('Here is my form');
    m.she.send = () => refuse('not_found', 409);
    await tab.send();
    assert.equal(tab.snapshot().draft, 'Here is my form', 'box keeps his words');
    assert.deepEqual(tab.snapshot().note.names, ['tax.pdf'], 'names the file he must pick again');
    assert.equal(tab.snapshot().files[0].why, 'gone');
    tab.files.remove(tab.snapshot().files[0].key);

    // While she answers, tellNow does nothing when files are attached.
    m.she.send = null;
    tab.type('first');
    const first = tab.send();
    await tick();
    m.say({ event: 'accepted', run: 'r_1' });
    await tick();
    tab.files.add([new File(['abc'], 'extra.txt', { type: 'text/plain' })]);
    await tick();
    tab.type('hint with file');
    const before = m.asked.filter((a) => a.p === '/send').length;
    await tab.tellNow();
    assert.equal(m.asked.filter((a) => a.p === '/send').length, before, 'never sent as steer hint');
    m.say({ event: 'reply', run: 'r_1', result: 'completed', text: 'Done.', cut: false, pictures: 0, shown: [] }, { event: 'end' });
    m.cut();
    await first;
    tab.close();
  });
});

test('a device without her passkey: why it stays locked, and the way over his phone; nothing about what is signed changes', async () => {
  const locked = async (error, caps, fn) => withDom(server, {}, async (d) => {
    const had = Object.getOwnPropertyDescriptor(d.w, 'PublicKeyCredential');
    if (caps !== null) d.w.PublicKeyCredential = Object.assign(function PublicKeyCredential() {}, caps ? { getClientCapabilities: async () => caps } : {});
    try {
      const m = madeUp(), asks = []; m.she.unlocked = false; const options = { challenge: 'x', rpId: 'app.example', allowCredentials: [{ type: 'public-key', id: 'k' }], userVerification: 'required' };
      const touch = m.deps.touch; m.deps.touch = async (o) => { asks.push(o); if (error) throw Object.assign(new Error('x'), { name: error }); return touch(o); };
      const { tab } = await page(d, m); await d.settle(20); const n = asks.length;
      if (tab.snapshot().at !== 'locked') tab.lock?.(); await d.settle(20);
      await fn({ d, m, tab, asks, n, options, error: (e) => { error = e; } });
    } finally { if (had) Object.defineProperty(d.w, 'PublicKeyCredential', had); else delete d.w.PublicKeyCredential; }
  });
  await locked('NotAllowedError', false, async ({ d, asks }) => {
    await d.click(d.q('[data-novie-unlock]')); await d.waitFor(() => d.q('[data-novie-key]')); const plain = asks.at(-1); assert.equal('hints' in plain, false);
    assert.match(d.q('[data-novie-key]').textContent, /only with the passkey that was set up for her[^]*the browser shows a code/);
    await d.click(d.q('[data-novie-phone]')); await d.settle(20); const { hints, ...rest } = asks.at(-1); assert.deepEqual([hints, rest], [['hybrid'], plain], 'the browser begins with its code; everything else is the same');
  });
  await locked('NotAllowedError', { hybridTransport: false }, async ({ d }) => { await d.click(d.q('[data-novie-unlock]')); await d.waitFor(() => d.q('[data-novie-key]')); await d.settle(20); assert.equal(d.q('[data-novie-phone]'), null); assert.match(d.q('[data-novie-key]').textContent, /open her on one that does/); });
  await locked('SecurityError', false, async ({ d }) => { await d.click(d.q('[data-novie-unlock]')); await d.waitFor(() => d.q('[data-novie-key]')); assert.equal(d.q('[data-novie-phone]'), null, 'not under the sentence that passkeys do not work here'); });
  await locked('Error', null, async ({ d }) => { await d.click(d.q('[data-novie-unlock]')); await d.waitFor(() => d.q('[data-novie-key]')); assert.equal(d.q('[data-novie-phone]'), null); assert.match(d.q('[data-novie-key]').textContent, /don.t work in this browser or app/); });
});

test('a page or a drawing in her answer can be looked at behind the wall: nothing of it stands in this page, its scripts never run, and only those two kinds', async () => {
  const evil = '<h1 style="color:red">Lemons</h1><img src=x onerror="window.__bad=1"><script>window.__bad=1</script><meta http-equiv="Content-Security-Policy" content="default-src *">';
  const svg = '<svg viewBox="0 0 9 9" onload="window.__bad=1"><script>window.__bad=1</script><circle r="4"/></svg>';
  const fence = (l, c) => '```' + l + '\n' + c + '\n```';
  await withDom(server, {}, async (d) => {
    globalThis.DOMParser = d.w.DOMParser;
    const { drawable, walled, asPicture, POLICY, MOST } = await d.ssr('/src/v2/lib/wall.ts');
    assert.deepEqual([['<h1>x</h1>', 'html'], ['<!DOCTYPE html><p>', ''], [svg, 'svg'], [svg, ''], ['<?xml version="1.0"?>\n' + svg, 'xml'], [svg, 'html'], ['<b>', ''], ['x=1', 'js'], ['<a/>', 'xml'], ['', 'html'], ['x'.repeat(MOST + 1), 'html']].map(([c, l]) => drawable(c, l)), ['page', 'page', 'drawing', 'drawing', 'drawing', 'drawing', null, null, null, null, null]);
    assert.ok(walled(evil).startsWith(`<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${POLICY}">`), 'ours is first'); assert.ok(!/script-src|https?:|\*|connect/.test(POLICY)); assert.ok(!/<script|default-src \*/.test(walled(evil).slice(20 + POLICY.length)) && /<h1 style="color:red">Lemons/.test(walled(evil)), 'hers comes after it, without what the policy has no say over');
    const left = walled('<html lang="nl"><head><link rel="preconnect" href="//x.y"><meta http-equiv="refresh" content="0;url=//x.y"><base href="//x.y"><style>p{color:red}</style></head><body class="b"><a href="#in" ping="//x.y">in</a><a href="//x.y">out</a><svg><a xlink:href="//x.y"><text>t</text></a></svg><iframe srcdoc="<link rel=preconnect href=//x.y>"></iframe><template shadowrootmode="open"><link rel="preconnect" href="//x.y"></template><p>stays</p></body></html>');
    assert.ok(!/x\.y|<iframe|<template|<base|refresh/.test(left), left); assert.ok(left.includes('<style>p{color:red}</style>') && left.includes('<body class="b"><a href="#in">in</a><a>out</a>') && left.includes('<p>stays</p>'), left);
    // Ways a link came through before (reviewer, Dec 28): hidden until the page is read a second time, on MathML, written by an animation, on a picture that is none. What is harmless stays.
    for (const c of ['<form><math><mtext></form><form><mglyph><style></math><a href="http://x.y/m">Click</a></style></mglyph></form></mtext></math></form>', '<math href="//x.y"><mrow xlink:href="//x.y"><mtext href="//x.y">t</mtext></mrow></math>', '<math><image href="data:text/html,<meta http-equiv=refresh content=0;url=//x.y>">t</image><feImage href="data:image/png,//x.y">t</feImage></math>', '<svg><image href="data:text/html,//x.y"/></svg>', '<svg><a><set attributeName="href" to="//x.y"/><animate attributeName="xlink:href" values="//x.y"/><set to="//x.y"/><text>t</text></a></svg>']) assert.ok(!/x\.y/.test(walled(c)), walled(c));
    for (const c of ['<svg><circle r="4"><animate attributeName="r" to="9"></animate></circle><image href="data:image/png;base64,AA=="></image><use href=" #i"></use></svg>', '<p data-href="x">p</p>']) assert.ok(walled(c).includes(c), walled(c));
    assert.equal(drawable('<!DOCTYPE  svg PUBLIC "a" "b"><svg/>', 'xml'), 'drawing');
    assert.match(decodeURIComponent(asPicture(svg)), /^data:image\/svg\+xml;charset=utf-8,<svg xmlns=/);
    // Comments before the drawing, a part inside with a namespace of its own, one that has it already: the drawing itself carries it, once.
    const NS = 'xmlns="http://www.w3.org/2000/svg"', drawn = (c) => decodeURIComponent(asPicture(c)).split('utf-8,')[1];
    assert.equal(drawn('<!-- <svg> icon -->\n<!-- two --><svg viewBox="0 0 1 1"/>'), `<!-- <svg> icon -->\n<!-- two --><svg ${NS} viewBox="0 0 1 1"/>`);
    assert.equal(drawn('<svg aria-label="a > b"><foreignObject><div xmlns="http://www.w3.org/1999/xhtml"/></foreignObject></svg>'), `<svg ${NS} aria-label="a > b"><foreignObject><div xmlns="http://www.w3.org/1999/xhtml"/></foreignObject></svg>`);
    assert.equal(drawn(`<svg ${NS}/>`), `<svg ${NS}/>`);
    assert.deepEqual([['<!-- lemon --><!-- b --><svg/>', 'html'], ['<!-- lemon --><p>x</p>', 'html'], ['<!-- never closed <svg>', 'xml'], ['<!--a-->'.repeat(20000) + '<b>', 'xml']].map(([c, l]) => drawable(c, l)), ['drawing', 'page', null, null]);
    const m = madeUp(); m.she.messages = [line('m_1', 'him', fence('html', '<p>mine</p>')), line('m_2', 'novie', `Here:\n\n${fence('html', evil)}\n\n${fence('svg', svg)}\n\n${fence('js', 'let a')}`)];
    await page(d, m); const buttons = () => d.qa('[data-novie-preview]'); assert.deepEqual(buttons().map((b) => b.dataset.noviePreview), ['page', 'drawing']);
    assert.equal(d.qa('.nt h1[style], .nt svg[viewBox="0 0 9 9"], .nt iframe').length, 0); assert.match(d.text(), /<h1 style="color:red">Lemons/, 'the code stays to be read');
    await d.click(buttons()[0]); await d.waitFor(() => d.q('[data-novie-previewed=page]')); const frame = () => d.q('[data-novie-previewed] iframe');
    assert.deepEqual([frame().getAttribute('sandbox'), frame().getAttribute('srcdoc') === walled(evil), frame().getAttribute('src'), frame().getAttribute('referrerpolicy')], ['', true, null, 'no-referrer']);
    assert.match(d.q('[data-novie-still]').textContent, /scripts don’t run here/); assert.equal(d.q('[data-novie-previewed] button[data-novie-run]'), null);
    const shut = async () => { await d.act(async () => { d.w.document.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); }); await d.waitFor(() => !d.q('[data-novie-previewed]')); }; await shut();
    await d.click(buttons()[1]); const pic = await d.waitFor(() => d.q('[data-novie-previewed=drawing] img')); assert.ok(pic.getAttribute('src').startsWith('data:image/svg+xml')); assert.ok(!frame()); assert.equal(d.w.__bad, undefined);
  });
});
