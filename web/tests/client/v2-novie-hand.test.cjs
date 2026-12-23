'use strict';
// Taking over Novie's computer (src/v2/data/novie-hand.ts, surfaces/NovieComputer.tsx, NovieKeyboard.tsx): the messages, the passkey, every end in words, the
// phone's keyboard. A made-up line, viewer and passkey; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const OFFER = { offer: { challenge: 'Y2hhbGxlbmdl', rpId: 'app.example.test', passkeys: ['AAAA', 'BBBB'] } };
const flags = (on) => async (rel) => (rel === '/api/features' ? { flags: { workspaceNovieComputer: true, workspaceNovieHand: on } } : undefined);
const plain = (list) => list.map((m) => [...m]);
const keyOf = (sym, down) => [3, 0, 5, sym >>> 24, (sym >> 16) & 255, (sym >> 8) & 255, sym & 255, down];
const textOf = (m) => new TextDecoder().decode(Uint8Array.from(m).subarray(3));

/** The line to her computer, the browser's passkey, and the viewer that shows the picture. */
function madeUp(d) {
  const lines = [], asked = [], views = [];
  let answer = async () => ({ id: 'AAAA', made: 'up' });
  let locked = false;
  class Line extends d.w.EventTarget {
    constructor() { super(); this.sent = []; this.readyState = 1; lines.push(this); }
    send(x) { this.sent.push(x); }
    say(o) { const e = new d.w.Event('message'); e.data = typeof o === 'string' ? o : JSON.stringify(o); this.dispatchEvent(e); }
    shut() { this.readyState = 3; this.dispatchEvent(new d.w.Event('close')); }
    close() { this.closed = true; this.shut(); }
  }
  class Viewer {
    constructor(target, line) { const c = d.w.document.createElement('canvas'); c.width = 1280; c.height = 800; target.append(c); Object.assign(this, { line, focused: 0 }); views.push(this); }
    focus() { this.focused += 1; }
    disconnect() {}
  }
  class Picture extends d.w.EventTarget { constructor() { super(); this.sent = []; } send(x) { this.sent.push(x); } }
  return {
    lines, asked, views,
    set answer(f) { answer = f; }, set locked(v) { locked = v; },
    handTools: { open: () => new Line(), passkey: (o) => { asked.push(o); return answer(); }, diaryLocked: async () => locked },
    tools: { load: async () => Viewer, open: () => new Picture() },
  };
}
const quiet = () => new Promise((r) => setTimeout(r, 20));

async function page(d, on = true) {
  // The switches are remembered across pages; each test starts by asking.
  (await d.ssr('/src/shared/request-cache.ts')).invalidateCached('noevia:features');
  const { NovieComputer } = await d.ssr('/src/v2/surfaces/NovieComputer.tsx');
  const m = madeUp(d);
  await d.mount(d.React.createElement(NovieComputer, { tools: m.tools, handTools: m.handTools }));
  await d.waitFor(() => m.views.length === 1, { what: 'the view' });
  await d.act(() => { for (let i = 0; i < 2; i += 1) m.views[0].line.dispatchEvent(new d.w.Event('message')); });
  if (on) await d.waitFor(() => d.q('.her-screen-go'), { what: 'the button' });
  return Object.assign(m, { go: () => d.q('.her-screen-go'), status: () => d.q('.her-screen-line').textContent, note: () => d.q('.her-screen-note').textContent });
}
async function inHand(d) {
  const p = await page(d);
  await d.click(p.go());
  await d.act(async () => { p.lines[0].say(OFFER); await quiet(); });
  await d.act(() => p.lines[0].say({ yours: 300 }));
  return p;
}

test('the bytes are the ones her computer reads', async () => {
  // The same list as in rs/crates/screen-hand/src/wire.rs.
  const { wire } = await server.ssrLoadModule('/src/v2/data/novie-hand.ts');
  assert.deepEqual(plain([wire.touch(Uint8Array.of(5, 1, 1, 2, 3, 4)), wire.key(0xff0d, true), wire.text('ab'), wire.stillHere(), wire.giveBack()]),
    [[2, 0, 5, 1, 2, 3, 4, 1], [3, 0, 5, 0, 0, 0xff, 0x0d, 1], [4, 0, 2, 97, 98], [5, 0, 0], [6, 0, 0]]);
  assert.deepEqual([...wire.touch(Uint8Array.of(4, 1, 0, 0, 1, 0, 0x20, 0xac))], keyOf(0x010020ac, 1));
  assert.deepEqual([...wire.answer('é')], [1, 0, 2, 0xc3, 0xa9]);
  for (const other of [[3, 1, 0, 0, 0, 0, 5, 0, 3, 32], [6, 0, 0, 0, 0, 0, 0, 0], [4, 1], [5, 129, 0, 0, 0, 0, 1]]) assert.equal(wire.touch(Uint8Array.from(other)), null);
});

test('every last word has its own words, and unknown ones a general one', async () => {
  const { endOf } = await server.ssrLoadModule('/src/v2/data/novie-hand.ts');
  const words = { 'gave-back': null, idle: 'idle', longest: 'longest', elsewhere: 'elsewhere', diary: 'diary', refused: 'passkey', late: 'passkey', silent: 'lost', 'line-lost': 'lost', 'page-left': 'lost', 'no-screen': 'unable', unreachable: 'unable', 'not-her': 'unable', busy: 'unable', ended: 'unable', bad: 'unable', 'something new': 'unable' };
  for (const [word, why] of Object.entries(words)) assert.equal(endOf(word), why, word);
  assert.equal(endOf(undefined), 'unable');
});

test('what a phone keyboard did becomes "back" and text', async () => {
  const { typedInto } = await server.ssrLoadModule('/src/v2/data/novie-hand.ts');
  assert.deepEqual(typedInto('__', '__a'), { back: 0, text: 'a' });
  assert.deepEqual(typedInto('__a', '__'), { back: 1, text: '' });
  assert.deepEqual(typedInto('__teh', '__the '), { back: 2, text: 'he ' }, 'a correction');
  assert.deepEqual(typedInto('__🙂', '__'), { back: 1, text: '' }, 'one sign, however long');
  assert.deepEqual(typedInto('__', '__'), { back: 0, text: '' });
});

test('take over, touch, type, give back', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await page(d);
    assert.equal(p.go().textContent, 'Take over');
    assert.equal(p.status(), "Live. You're watching.");
    assert.equal(d.q('.her-screen-before').textContent, "Programs on Novie's computer can see what you type there, and it travels through Cloudflare.", 'said before he starts');
    await d.click(p.go());
    assert.equal(p.go().textContent, 'Asking for your passkey…');
    const [line] = p.lines;
    await d.act(async () => { line.say(OFFER); await quiet(); });
    assert.deepEqual(p.asked, [{ challenge: 'Y2hhbGxlbmdl', rpId: 'app.example.test', userVerification: 'required', timeout: 110000, allowCredentials: [{ id: 'AAAA', type: 'public-key' }, { id: 'BBBB', type: 'public-key' }] }]);
    assert.equal(textOf(line.sent[0]), '{"id":"AAAA","made":"up"}');
    // Not before her computer says so.
    p.views[0].line.send(Uint8Array.of(5, 1, 0, 9, 0, 9));
    assert.equal(line.sent.length, 1);
    assert.ok(d.q('[data-mine]') === null);
    await d.act(() => line.say({ yours: 300 }));
    assert.equal(p.go().textContent, 'Give back to Novie');
    assert.equal(p.status(), 'You have it. It goes back to Novie after 5 minutes without a touch.');
    assert.ok(d.q('[data-mine]') && p.views[0].focused === 1);
    p.views[0].line.send(Uint8Array.of(5, 1, 0, 9, 0, 9));
    assert.deepEqual([...line.sent[1]], [2, 0, 5, 0, 9, 0, 9, 1]);
    await d.click(d.q('.her-screen-frame'));
    assert.equal(d.q('.her-screen-tip').textContent, '', 'no longer only watching');
    await d.click(p.go());
    assert.deepEqual([...line.sent.at(-1)], [6, 0, 0]);
    await d.act(() => line.say({ over: 'gave-back' }));
    assert.equal(p.go().textContent, 'Take over');
    assert.equal(p.note(), '', 'he knows why');
    assert.ok(line.closed && p.views[0].viewOnly && !d.q('[data-mine]'));
  });
});

test('the last half minute is counted, and a touch ends the count', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    await d.act(() => p.lines[0].say({ soon: 30 }));
    assert.equal(p.status(), 'Goes back to Novie in 30 s. Touch the picture to keep it.');
    await d.act(() => new Promise((r) => setTimeout(r, 1100)));
    assert.equal(p.status(), 'Goes back to Novie in 29 s. Touch the picture to keep it.');
    await d.act(() => p.views[0].line.send(Uint8Array.of(5, 0, 0, 9, 0, 9)));
    assert.equal(p.status(), 'You have it. It goes back to Novie after 5 minutes without a touch.');
    await d.act(() => p.lines[0].say({ over: 'idle' }));
    assert.equal(p.note(), '5 minutes without a touch: Novie has it again.');
    await d.click(p.go());
    assert.equal(p.note(), '', 'a new try starts clean');
  });
});

test('"still here" goes out by itself every five seconds, and counts as no touch', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    await d.act(() => p.lines[0].say({ soon: 30 }));
    await d.act(() => new Promise((r) => setTimeout(r, 5200)));
    assert.deepEqual(plain(p.lines[0].sent.slice(1)), [[5, 0, 0]]);
    assert.match(p.status(), /^Goes back to Novie in 2\d s/);
  });
});

test('no passkey, the Diary lock, a broken line: she keeps it, and he reads why', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await page(d);
    const attempt = async (then) => { await d.click(p.go()); await d.act(async () => { await then(p.lines.at(-1)); await quiet(); }); assert.equal(p.go().textContent, 'Take over'); return p.note(); };
    const named = (name) => async () => { throw Object.assign(new Error('x'), { name }); };
    p.answer = named('NotAllowedError');
    assert.equal(await attempt((l) => l.say(OFFER)), '', 'he closed the prompt');
    assert.equal(p.lines.at(-1).sent.length, 0);
    p.answer = named('SecurityError');
    assert.equal(await attempt((l) => l.say(OFFER)), "Her computer didn't accept that passkey.");
    p.answer = async () => ({});
    assert.equal(await attempt((l) => l.say({ over: 'refused' })), "Her computer didn't accept that passkey.");
    assert.equal(await attempt((l) => l.say({ over: 'unreachable' })), "Taking over isn't possible right now. Watching still works.");
    assert.equal(await attempt((l) => l.shut()), "Taking over isn't possible right now. Watching still works.");
    p.locked = true;
    assert.equal(await attempt((l) => l.shut()), 'Your Diary was read in Noevia, so you can only watch for now.');
    assert.equal(await attempt(async (l) => { l.say(OFFER); await quiet(); l.shut(); }), 'The connection broke, so Novie has it again.');
    // Nonsense on the line changes nothing.
    await d.click(p.go());
    await d.act(async () => { for (const x of ['{', '7', 'null', '{"offer":{"challenge":1}}', '{"soon":5}']) p.lines.at(-1).say(x); await quiet(); });
    assert.equal(p.go().textContent, 'Asking for your passkey…');
  });
});

test('Paste types the text out in pieces, and says when it cannot', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    const [line] = p.lines;
    let clip = async () => 'pa ß 🙂';
    Object.defineProperty(d.w.navigator, 'clipboard', { configurable: true, value: { readText: () => clip() } });
    const paste = async () => { const n = line.sent.length; await d.click(d.byText('button', 'Paste')); await d.act(quiet); return line.sent.slice(n); };
    assert.deepEqual((await paste()).map(textOf), ['pa ß 🙂']);
    clip = async () => '🙂'.repeat(4000);
    const long = await paste();
    assert.deepEqual(long.map((m) => m.length - 3), [4000, 4000, 4000, 4000]);
    assert.equal(long.map(textOf).join(''), '🙂'.repeat(4000));
    clip = async () => 'x'.repeat(4001);
    assert.deepEqual(await paste(), []);
    assert.equal(p.note(), "That's too long to paste. 4,000 characters at most.");
    clip = async () => { throw new Error('no'); };
    assert.deepEqual(await paste(), []);
    assert.equal(p.note(), "Your browser doesn't allow pasting here. Use the keyboard.");
  });
});

test("the phone's keyboard: letters, corrections, back, Tab, and nothing stays in the field", async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    const [line] = p.lines;
    const field = d.q('textarea.her-screen-keys');
    const press = d.byText('button', 'Keyboard');
    await d.click(press);
    assert.ok(d.w.document.activeElement === field);
    assert.equal(d.byText('button', 'Keyboard').getAttribute('aria-pressed'), 'true');
    const typed = async (change) => {
      const n = line.sent.length;
      field.value = change(field.value);
      await d.act(() => field.dispatchEvent(new d.w.InputEvent('input', { bubbles: true })));
      return plain(line.sent.slice(n));
    };
    assert.deepEqual(await typed((v) => `${v}teh`), [[4, 0, 3, 116, 101, 104]]);
    const back = [keyOf(0xff08, 1), keyOf(0xff08, 0)];
    assert.deepEqual(await typed((v) => `${v.slice(0, -2)}he`), [...back, ...back, [4, 0, 2, 104, 101]]);
    assert.deepEqual(await typed((v) => v.slice(0, -1)), back);
    assert.deepEqual(await typed((v) => `${v}\n`), [[4, 0, 1, 10]]);
    const n = line.sent.length;
    await d.act(() => field.dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })));
    assert.deepEqual(plain(line.sent.slice(n)), [keyOf(0xff09, 1), keyOf(0xff09, 0)]);
    await typed((v) => v + 'p'.repeat(300));
    assert.match(field.value, /^_+$/, 'emptied');
    await typed((v) => `${v}pw`);
    assert.match(field.value, /pw$/);
    await d.click(press);
    assert.ok(d.w.document.activeElement !== field);
    assert.match(field.value, /^_+$/);
    await d.act(() => line.say({ over: 'elsewhere' }));
    assert.ok(d.q('textarea.her-screen-keys') === null);
    assert.equal(p.note(), 'You took over on another device.');
  });
});

test('Shift+Esc leads out of the picture to the button; other keys stay in it', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    const canvas = d.q('.her-screen-picture canvas');
    const press = (init) => { const e = new d.w.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }); canvas.dispatchEvent(e); return e.defaultPrevented; };
    p.go().blur();
    assert.equal(press({ key: 'Escape' }), false);
    assert.ok(d.w.document.activeElement !== p.go());
    assert.equal(press({ key: 'Escape', shiftKey: true }), true);
    assert.ok(d.w.document.activeElement === p.go());
  });
});

test('no switch, no button; and leaving the page closes the line', async () => {
  await withDom(server, { handler: flags(false) }, async (d) => {
    const p = await page(d, false);
    await d.act(quiet);
    assert.ok(p.go() === null);
    assert.ok(!d.w.document.body.textContent.includes('Take over') && !d.q('.her-screen-before'));
  });
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    await d.mount(null);
    assert.ok(p.lines[0].closed);
  });
});

test('a hidden tab keeps the view while he has it, and lets go of it otherwise', async () => {
  await withDom(server, { handler: flags(true) }, async (d) => {
    const p = await inHand(d);
    let gone = 0;
    p.views[0].disconnect = () => { gone += 1; };
    let seen = 'hidden';
    Object.defineProperty(d.w.document, 'visibilityState', { configurable: true, get: () => seen });
    const turn = () => d.act(() => d.w.document.dispatchEvent(new d.w.Event('visibilitychange')));
    await turn();
    assert.equal(gone, 0);
    seen = 'visible';
    await turn();
    assert.equal(p.views.length, 1, 'the same view');
    await d.act(() => p.lines[0].say({ over: 'silent' }));
    seen = 'hidden';
    await turn();
    assert.equal(gone, 1);
  });
});

test('nothing he does goes out before her computer says he has it, nor after the end', async () => {
  await withDom(server, {}, async (d) => {
    const { takeOver } = await d.ssr('/src/v2/data/novie-hand.ts');
    const m = madeUp(d);
    const hand = takeOver(() => {}, m.handTools);
    const [line] = m.lines;
    const everything = () => { hand.touch(Uint8Array.of(5, 1, 0, 9, 0, 9)); hand.tap(0xff0d); hand.text('x'); };
    everything();
    line.say(OFFER);
    await quiet();
    assert.equal(line.sent.length, 1, 'the passkey answer');
    everything();
    assert.equal(line.sent.length, 1);
    line.say({ yours: 300 });
    everything();
    assert.equal(line.sent.length, 5);
    line.say({ over: 'idle' });
    everything();
    assert.equal(line.sent.length, 5);
  });
});

test('without a live picture nothing he types, taps or pastes goes out, not later either, and the page says so', async () => {
  for (const [name, code] of [['the hour is over', 4005], ['the line is lost', 1006]]) {
    await withDom(server, { handler: flags(true) }, async (d) => {
      const p = await inHand(d);
      const [line] = p.lines;
      const box = () => d.q('.her-screen-keys');
      const paste = () => d.qa('button').find((b) => b.textContent.trim() === 'Paste');
      d.w.navigator.clipboard ??= {};
      Object.defineProperty(global.navigator, 'clipboard', { configurable: true, value: { readText: async () => 'pasted' } });
      // A key and the pointer are held when the picture goes.
      p.views[0].line.send(Uint8Array.of(4, 1, 0, 0, 0, 0, 0xff, 0xe1));
      p.views[0].line.send(Uint8Array.of(5, 1, 0, 9, 0, 9));
      await d.act(() => { box().focus(); });
      const before = line.sent.length;
      await d.act(() => { const e = new d.w.Event('close'); e.code = code; p.views[0].line.dispatchEvent(e); });
      assert.deepEqual(plain(line.sent.slice(before)), [keyOf(0xffe1, 0), [2, 0, 5, 0, 9, 0, 9, 0]], `${name}: what he held is let go, nothing else`);
      const quietFrom = line.sent.length;
      assert.match(d.q('.her-screen-off').textContent, /Nothing you type is sent\./, name);
      assert.doesNotMatch(p.status(), /You have it/, name);
      await d.setValue(box(), box().value + 'pw');
      await d.act(() => { box().dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true })); });
      await d.click(paste());
      await d.act(quiet);
      assert.match(box().value, /^_+$/, `${name}: and it does not stay in the hidden field either`);
      assert.equal(line.sent.length, quietFrom, `${name}: nothing goes out`);
      await d.waitFor(() => p.views.length === 2, { what: 'the next view', timeout: 4000 });
      p.views[1].line.send(Uint8Array.of(4, 1, 0, 0, 0, 0, 0, 65));
      assert.equal(line.sent.length, quietFrom, `${name}: a new view that shows nothing yet counts as none`);
      await d.act(() => { for (let i = 0; i < 2; i += 1) p.views[1].line.dispatchEvent(new d.w.Event('message')); });
      assert.match(p.status(), /You have it/, name);
      assert.equal(line.sent.length, quietFrom, `${name}: and nothing is sent later in one go`);
      await d.setValue(box(), box().value + 'x');
      assert.deepEqual(line.sent.slice(quietFrom).map((m) => [m[0], textOf(m)]), [[4, 'x']], `${name}: live again, only the new letter`);
      await d.act(() => { const e = new d.w.Event('close'); e.code = code; p.views[1].line.dispatchEvent(e); });
      await d.click(p.go());
      assert.deepEqual([...line.sent.at(-1)], [6, 0, 0], `${name}: giving back always works`);
    });
  }
});
