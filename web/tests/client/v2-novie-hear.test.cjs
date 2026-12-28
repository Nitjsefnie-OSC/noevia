'use strict';
// Speaking into Novie's box (src/v2/data/hearing.ts, lib/plain-sound.ts, public/plain-sound-worklet.js, the box in surfaces/NovieChat.tsx): the microphone opens with
// a press only and is let go in every case, the words go into the box and never to her, and nothing is kept. Made-up sound and a made-up microphone; no network.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const WEB = path.join(__dirname, '..', '..');
const tick = async (n = 8) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };

// ── The sound itself ──────────────────────────────────────────────────────────────────────────

const tone = (rate, seconds, ...parts) => Float32Array.from({ length: Math.round(rate * seconds) }, (_, i) => parts.reduce((s, [hz, loud]) => s + loud * Math.sin((2 * Math.PI * hz * i) / rate), 0));
/** How loud one tone is in the plain sound. */
const loudness = (bytes, hz) => {
  const view = new DataView(bytes.buffer), n = bytes.length / 2;
  let s = 0, c = 0;
  for (let i = 0; i < n; i += 1) { const x = view.getInt16(i * 2, true) / 32768; s += x * Math.sin((2 * Math.PI * hz * i) / 16000); c += x * Math.cos((2 * Math.PI * hz * i) / 16000); }
  return (2 * Math.hypot(s, c)) / n;
};

test('plain sound: 16 kHz from what real devices give, with the tone kept and nothing folded back from above', async () => {
  const { plainSound } = await server.ssrLoadModule('/src/v2/lib/plain-sound.ts');
  for (const rate of [48000, 44100, 24000, 16000]) {
    const above = rate > 24000 ? [[11000, 0.4]] : [];
    const sound = plainSound([tone(rate, 1, [440, 0.4], ...above)], rate);
    assert.equal(sound.length, 32000, `${rate}: one second is 16000 samples of 2 bytes`);
    assert.ok(Math.abs(loudness(sound, 440) - 0.4) < 0.01, `${rate}: ${loudness(sound, 440)}`);
    if (above.length) assert.ok(loudness(sound, 5000) < 0.004, `${rate}: 11 kHz would come back at 5 kHz: ${loudness(sound, 5000)}`);
  }
});

test('plain sound: little-endian, never louder than full, in pieces as in one, two minutes at most', async () => {
  const { plainSound, LONGEST_BYTES } = await server.ssrLoadModule('/src/v2/lib/plain-sound.ts');
  assert.deepEqual([...plainSound([Float32Array.of(0, 1, -1, 2, -2, 0.5)], 16000)], [0, 0, 0xff, 0x7f, 0, 0x80, 0xff, 0x7f, 0, 0x80, 0, 0x40]);
  const whole = tone(48000, 0.5, [300, 0.3]);
  assert.deepEqual(plainSound([whole.slice(0, 1000), whole.slice(1000, 1001), whole.slice(1001)], 48000), plainSound([whole], 48000));
  assert.equal(plainSound([], 48000).length, 0);
  assert.equal(LONGEST_BYTES, 3840000);
  assert.equal(plainSound([new Float32Array(16000 * 121)], 16000).length, LONGEST_BYTES);
});

test('the audio thread hands on every sample once, as one channel, and what is left when it is told to stop', () => {
  let Kind;
  const context = vm.createContext({ AudioWorkletProcessor: class { constructor() { this.port = { sent: [], postMessage(m) { this.sent.push(m); } }; } }, registerProcessor: (name, k) => { assert.equal(name, 'plain-sound'); Kind = k; }, Float32Array });
  vm.runInContext(fs.readFileSync(path.join(WEB, 'public', 'plain-sound-worklet.js'), 'utf8'), context);
  const it = new Kind();
  let n = 0;
  for (let i = 0; i < 40; i += 1) {
    const left = Float32Array.from({ length: 128 }, () => (n += 1)), right = left.map((v) => v + 2);
    assert.equal(it.process([i % 2 ? [left, right] : [left]]), true);
  }
  assert.equal(it.process([[]]), true, 'a microphone that has nothing yet');
  it.port.onmessage({ data: 'stop' });
  const sent = it.port.sent;
  assert.equal(sent.at(-1), null, 'that was all');
  const got = sent.slice(0, -1).flatMap((p) => [...p]);
  assert.equal(got.length, 40 * 128);
  assert.ok(got.every((v, i) => v === i + 1 + (Math.floor(i / 128) % 2 ? 1 : 0)));
  assert.equal(it.process([[Float32Array.of(1)]]), false, 'and nothing after it');
  assert.equal(sent.at(-1), null);
});

// ── Listening ─────────────────────────────────────────────────────────────────────────────────

/** A microphone, a clock and a listening service that do what a test says. */
function madeUp({ seconds = 1, silent = false } = {}) {
  const m = { opened: 0, stopped: 0, dropped: 0, sent: [], put: [], time: 0, ended: null, fail: null, hold: null, reply: async () => ({ text: 'Water the lemon tree.' }) };
  let beat = null;
  m.deps = {
    open: async (ended, gone) => {
      if (m.hold) await m.hold;
      if (m.fail) throw m.fail;
      m.opened += 1; m.ended = ended;
      let live = true;
      const shut = () => { if (live) { live = false; m.dropped += 1; } };
      if (gone.aborted) shut(); else gone.addEventListener('abort', shut);
      return { rate: 16000, stop: async () => { live = false; m.stopped += 1; return [silent ? new Float32Array(16000 * seconds) : tone(16000, seconds, [440, 0.4])]; } };
    },
    now: () => m.time,
    every: (fn) => { beat = fn; return () => { beat = null; }; },
  };
  m.write = (sound, signal) => { m.sent.push({ bytes: sound.length, signal }); return m.reply(signal); };
  m.later = async (ms) => { m.time += ms; beat?.(); await tick(); };
  m.ticking = () => !!beat;
  m.open = () => m.opened - m.stopped - m.dropped;
  return m;
}
const make = async (m) => { const { Hearing } = await server.ssrLoadModule('/src/v2/data/hearing.ts'); return new Hearing(m.write, (text) => m.put.push(text), m.deps); };
const OFF = { at: 'off', seconds: 0, why: null };

test('two presses: it listens, lets go of the microphone, and puts the words into the box', async () => {
  const m = madeUp(), it = await make(m), seen = [];
  it.subscribe(() => seen.push(it.snapshot().at));
  assert.equal(m.opened, 0, 'nothing opens by itself');
  await it.start();
  await m.later(7300);
  assert.deepEqual(it.snapshot(), { at: 'listening', seconds: 7, why: null });
  await it.finish();
  assert.deepEqual([m.put, m.sent.map((s) => s.bytes), m.open(), m.ticking()], [['Water the lemon tree.'], [32000], 0, false]);
  assert.deepEqual(it.snapshot(), OFF);
  assert.deepEqual([...new Set(seen)], ['asking', 'listening', 'writing', 'off']);
  await it.finish();
  assert.equal(m.sent.length, 1, 'a second stop does nothing');
});

test('it stops by itself after two minutes, when the page is hidden, and when the device takes the microphone away; what was heard is written down', async () => {
  for (const [how, stop] of [['two minutes', (m) => m.later(120000)], ['hidden', async (m, it) => { it.hidden(); await tick(); }], ['a call', async (m) => { m.ended(); await tick(); }]]) {
    const m = madeUp(), it = await make(m);
    await it.start();
    await m.later(119900);
    assert.equal(it.snapshot().at, 'listening', how);
    await stop(m, it);
    assert.deepEqual([m.open(), m.put.length, it.snapshot().at], [0, 1, 'off'], how);
  }
});

test('Cancel lets go and throws away, whenever it comes', async () => {
  // While the browser is still asking him.
  let go;
  const asking = madeUp();
  asking.hold = new Promise((r) => { go = r; });
  let it = await make(asking);
  const begun = it.start();
  it.cancel();
  go();
  await begun;
  assert.deepEqual([asking.opened, asking.dropped, it.snapshot()], [1, 1, OFF], 'the microphone he no longer wants is shut at once');
  // Hidden while the browser is asking: the same.
  const away = madeUp();
  away.hold = new Promise((r) => { go = r; });
  it = await make(away);
  const second = it.start();
  it.hidden();
  go();
  await second;
  assert.deepEqual([away.open(), it.snapshot()], [0, OFF]);
  // While it listens.
  const listening = madeUp();
  it = await make(listening);
  await it.start();
  it.cancel();
  await tick();
  assert.deepEqual([listening.open(), listening.dropped, listening.sent.length, listening.put.length, listening.ticking()], [0, 1, 0, 0, false]);
  // While it is written down: the request ends, and words that come all the same go nowhere.
  const writing = madeUp();
  writing.reply = () => new Promise((r) => { writing.answer = r; });
  it = await make(writing);
  await it.start();
  const done = it.finish();
  await tick();
  assert.equal(it.snapshot().at, 'writing');
  it.cancel();
  assert.equal(writing.sent[0].signal.aborted, true);
  writing.answer({ text: 'too late' });
  await done;
  assert.deepEqual([writing.put, it.snapshot()], [[], OFF]);
  // And it can be used again.
  await it.start();
  assert.equal(it.snapshot().at, 'listening');
  it.cancel();
});

test('nothing said, a press too short, no microphone, a service that says no: one word for why, and an empty box', async () => {
  const { NoEar } = await server.ssrLoadModule('/src/v2/data/hearing.ts');
  for (const [why, set] of [
    ['nothing', (m) => { m.reply = async () => ({ text: '  ' }); }],
    ['busy', (m) => { m.reply = async () => ({ why: 'busy' }); }],
    ['broken', (m) => { m.reply = async () => { throw new Error('x'); }; }],
    ['refused', (m) => { m.fail = new NoEar('refused'); }],
    ['cannot', (m) => { m.fail = new Error('something new'); }],
    [null, (m) => { m.reply = async () => null; }],
  ]) {
    const m = madeUp(), it = await make(m);
    set(m);
    await it.start();
    await it.finish();
    assert.deepEqual([it.snapshot(), m.put, m.open()], [{ ...OFF, why }, [], 0], String(why));
    m.fail = null;
    await it.start();
    assert.equal(it.snapshot().why, null, 'the next press starts afresh');
    it.cancel();
  }
  const short = madeUp({ seconds: 0.2 }), it = await make(short);
  await it.start();
  await it.finish();
  assert.deepEqual([it.snapshot().why, short.sent.length], ['nothing', 0], 'nothing is sent for a slip of the finger');
});

test('her name is written as she writes it, as a whole word only', async () => {
  const { herName, putIn } = await server.ssrLoadModule('/src/v2/data/hearing.ts');
  assert.equal(herName("Novi, tell Novi's friend. NOVI novi Novinka Innovi Novié"), "Novie, tell Novie's friend. NOVI novi Novinka Innovi Novié");
  for (const [text, from, to, heard, want, end] of [
    ['', 0, 0, 'Hello.', 'Hello.', 6], ['Water', 5, 5, 'the tree', 'Water the tree', 14], ['Water ', 6, 6, 'the tree', 'Water the tree', 14],
    ['Water, please', 5, 5, 'the tree', 'Water the tree, please', 14], ['one three', 4, 4, 'two', 'one two three', 7], ['one X three', 4, 5, 'two', 'one two three', 7], ['(', 1, 1, 'a', '( a', 3],
  ]) assert.deepEqual(putIn(text, from, to, heard), { text: want, end }, JSON.stringify([text, from, to]));
});

// ── The real microphone's handling, with a made-up browser ────────────────────────────────────

test('the browser: one microphone, let go on every way out; a refusal, a page without leave and a browser without the means are told apart', async () => {
  await withDom(server, {}, async (d) => {
    const saved = Object.fromEntries(['AudioContext', 'AudioWorkletNode'].map((k) => [k, global[k]]));
    const b = { tracks: [], asked: 0, constraints: null, refuse: null, contexts: [], modules: [] };
    const media = { getUserMedia: async (c) => { b.asked += 1; b.constraints = c; if (b.refuse) throw Object.assign(new Error('no'), { name: b.refuse }); const track = { live: true, onended: null, stop() { this.live = false; } }; b.tracks.push(track); return { getTracks: () => [track] }; } };
    Object.defineProperty(d.w.navigator, 'mediaDevices', { value: media, configurable: true });
    global.AudioContext = class {
      constructor() { this.sampleRate = 48000; this.state = 'running'; b.contexts.push(this); this.audioWorklet = { addModule: async (url) => { if (b.noModule) throw new Error('blocked'); b.modules.push(url); } }; this.destination = {}; }
      async resume() {} createMediaStreamSource() { return { connect() {}, disconnect() {} }; } async close() { this.state = 'closed'; }
    };
    global.AudioWorkletNode = class { constructor() { const node = this; this.port = { onmessage: null, postMessage() { node.port.onmessage?.({ data: new Float32Array(48000).fill(0.1) }); node.port.onmessage?.({ data: null }); } }; } connect() {} disconnect() {} };
    try {
      const { Hearing } = await d.ssr('/src/v2/data/hearing.ts');
      const sent = [], put = [];
      const it = new Hearing(async (s) => { sent.push(s.length); return { text: 'Hello' }; }, (t) => put.push(t));
      const shut = () => b.tracks.every((t) => !t.live) && b.contexts.every((c) => c.state === 'closed');
      await it.start();
      assert.deepEqual([it.snapshot().at, b.asked, b.modules, shut()], ['listening', 1, ['/plain-sound-worklet.js'], false]);
      assert.ok(b.constraints.audio && !('video' in b.constraints));
      await it.finish();
      assert.deepEqual([sent, put, shut()], [[32000], ['Hello'], true]);
      await it.start();
      it.cancel();
      assert.equal(shut(), true, 'let go within the press itself');
      b.noModule = true;
      await it.start();
      assert.deepEqual([it.snapshot().why, shut()], ['cannot', true]);
      b.noModule = false;
      for (const [name, why] of [['NotAllowedError', 'refused'], ['NotFoundError', 'none'], ['NotReadableError', 'in_use'], ['TypeError', 'cannot']]) {
        b.refuse = name;
        await it.start();
        assert.equal(it.snapshot().why, why, name);
      }
      b.refuse = null;
      const asked = b.asked;
      d.w.document.featurePolicy = { allowsFeature: (f) => f !== 'microphone' };
      await it.start();
      assert.deepEqual([it.snapshot().why, b.asked], ['reload', asked], 'a page loaded without leave does not even ask');
      delete d.w.document.featurePolicy;
      Object.defineProperty(d.w.navigator, 'mediaDevices', { value: undefined, configurable: true });
      await it.start();
      assert.equal(it.snapshot().why, 'cannot');
    } finally { for (const [k, v] of Object.entries(saved)) { if (v === undefined) delete global[k]; else global[k] = v; } }
  });
});

// ── The way to his machine ────────────────────────────────────────────────────────────────────

const openTab = async (d, answer) => {
  const asked = [];
  const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts');
  const tab = new NovieTab('u1', {
    fetch: async (url, init = {}) => {
      const p = url.replace('/api/novie-tab', '');
      asked.push({ p, init });
      if (p === '/hear') return answer(init);
      return new Response(JSON.stringify(p === '/status' ? { unlocked: true, novie: 'awake', wakes: null, runs: [], approval: null } : { messages: [], older: null }));
    },
    touch: async () => ({}), uuid: () => 'id', tab: () => 't1', now: () => Date.now(), later: () => () => {}, visible: () => true, opening: { take: () => false, still: () => false },
  });
  await tab.open();
  return { tab, asked };
};
const no = (code, status = 503) => new Response(JSON.stringify({ event: 'error', code }), { status });

test('the sound goes to the tab’s own address as plain bytes; every code has its reason, and an unknown one means that nobody is there', async () => {
  await withDom(server, {}, async (d) => {
    let answer = async () => new Response(JSON.stringify({ text: 'Hello' }));
    const { tab, asked } = await openTab(d, (init) => answer(init));
    const sound = new Uint8Array(320), signal = new AbortController().signal;
    assert.deepEqual(await tab.writeDown(sound, signal), { text: 'Hello' });
    const { init } = asked.at(-1);
    assert.deepEqual([init.method, init.headers['Content-Type'], init.body], ['POST', 'application/octet-stream', sound]);
    for (const [code, why] of [['too_long', 'too_long'], ['bad_request', 'broken'], ['busy', 'busy'], ['no_room', 'no_room'], ['broken', 'broken'], ['lost', 'away'], ['something_new', 'away']]) {
      answer = async () => no(code);
      assert.deepEqual(await tab.writeDown(sound, signal), { why }, code);
    }
    answer = async () => { throw new TypeError('Failed to fetch'); };
    assert.deepEqual(await tab.writeDown(sound, signal), { why: 'away' });
    answer = async () => new Response('<html>', { status: 502 });
    assert.deepEqual(await tab.writeDown(sound, signal), { why: 'away' });
    answer = async () => no('locked', 423);
    assert.equal(await tab.writeDown(sound, signal), null);
    assert.equal(tab.snapshot().at, 'locked');
    // An answer that comes after the sign-out.
    let go;
    answer = () => new Promise((r) => { go = r; });
    const late = tab.writeDown(sound, signal);
    await tick();
    tab.close();
    go(new Response(JSON.stringify({ text: 'secret' })));
    assert.equal(await late, null);
  });
});

// ── In the box ────────────────────────────────────────────────────────────────────────────────

async function boxOf(d, m = madeUp(), flags = null) {
  const { tab, asked } = await openTab(d, async () => new Response(JSON.stringify({ text: 'Hello' })));
  const { Box } = await d.ssr('/src/v2/surfaces/NovieChat.tsx');
  const React = d.React, h = React.createElement;
  const Page = () => {
    const state = React.useSyncExternalStore(tab.subscribe, tab.snapshot, tab.snapshot);
    return state.at === 'open' ? h(Box, { state, tab, deps: flags ? undefined : m.deps }) : h('p', null, 'locked');
  };
  await d.mount(h(Page));
  await d.settle(20);
  return { tab, asked, m };
}
const speak = (d) => d.q('[data-novie-speak]');
const area = (d) => d.q('[data-novie-box]');

test('in the box: the microphone while it is empty, Stop while it listens, Send as soon as there is text; nothing is ever sent', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab, asked } = await boxOf(d, m);
    assert.equal(speak(d).getAttribute('aria-label'), 'Speak instead of typing');
    assert.equal(!!d.q('[data-novie-send]'), false);
    await d.click(speak(d));
    assert.equal(speak(d).getAttribute('aria-label'), 'Stop and write it down');
    assert.equal(d.q('[role=status]').textContent, 'Listening');
    await d.act(() => m.later(5000));
    assert.match(d.q('.nt-hear').textContent, /Listening0:05 of 2:00/);
    await d.click(speak(d));
    await d.settle(30);
    assert.equal(tab.snapshot().draft, 'Hello');
    assert.equal(area(d).value, 'Hello');
    assert.equal(!!speak(d), false);
    assert.equal(d.q('[data-novie-send]').disabled, false);
    assert.equal(!!d.q('.nt-hear'), false);
    assert.deepEqual(asked.filter((a) => a.p === '/send'), [], 'he sends it himself');
    assert.equal(asked.filter((a) => a.p === '/hear').length, 1);
    await d.setValue(area(d), '');
    assert.ok(speak(d), 'empty again');
  });
});

test('in the box: words go where the cursor is; what he typed meanwhile stays', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab } = await boxOf(d, m);
    await d.click(speak(d));
    await d.setValue(area(d), 'Say to her');
    assert.equal(speak(d).dataset.novieSpeak, 'listening', 'typing does not end it');
    area(d).focus();
    area(d).setSelectionRange(4, 4);
    await d.click(speak(d));
    await d.settle(30);
    assert.equal(tab.snapshot().draft, 'Say Hello to her');
  });
});

test('in the box: Cancel, Escape, a lock and leaving the page let go of the microphone and leave nothing behind', async () => {
  for (const [how, go] of [
    ['Cancel', (d) => d.click(d.q('[data-novie-hear-cancel]'))],
    ['Escape', (d) => d.act(async () => { area(d).dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); })],
    ['a lock', (d, tab) => d.act(async () => { tab.lock(); })],
    ['another page', (d) => d.mount(d.React.createElement('p', null, 'elsewhere'))],
    ['a reload', (d) => d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); })],
  ]) {
    await withDom(server, {}, async (d) => {
      const m = madeUp(), { tab, asked } = await boxOf(d, m);
      await d.click(speak(d));
      assert.equal(m.open(), 1, how);
      await go(d, tab);
      await d.settle(30);
      assert.deepEqual([m.open(), m.dropped, tab.snapshot().draft], [0, 1, ''], how);
      assert.equal(asked.some((a) => a.p === '/hear'), false, how);
    });
  }
});

test('in the box: a phone that is locked while he speaks lets go at once, and his words are there when he is back', async () => {
  await withDom(server, {}, async (d) => {
    const m = madeUp(), { tab } = await boxOf(d, m);
    await d.click(speak(d));
    Object.defineProperty(d.w.document, 'visibilityState', { value: 'hidden', configurable: true });
    await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); });
    assert.equal(m.open(), 0);
    await d.settle(30);
    assert.equal(tab.snapshot().draft, 'Hello');
  });
});

test('in the box: every reason has its sentence, said to a screen reader too, and only the page without leave offers a reload', async () => {
  const { NoEar } = await server.ssrLoadModule('/src/v2/data/hearing.ts');
  await withDom(server, {}, async (d) => {
    const m = madeUp();
    await boxOf(d, m);
    const said = new Set();
    for (const why of ['refused', 'not_ready', 'reload', 'none', 'in_use', 'cannot', 'nothing', 'too_long', 'busy', 'no_room', 'away', 'broken']) {
      m.fail = new NoEar(why);
      await d.click(speak(d));
      await d.settle(10);
      const line = d.q(`[data-novie-hear-why="${why}"]`);
      assert.equal(line?.getAttribute('role'), 'alert', why);
      assert.ok(line.textContent.length > 15 && !/novie\./.test(line.textContent), why);
      said.add(line.textContent);
      assert.equal(!!d.q('.nt-reload'), why === 'reload', why);
      // After a word was heard he is told that it is gone.
      if (['too_long', 'busy', 'no_room', 'away', 'broken'].includes(why)) assert.match(line.textContent, /What you said wasn’t kept/, why);
    }
    assert.equal(said.size, 12);
  });
});

test('without the server’s switch there is no microphone', async () => {
  for (const [flags, want] of [[{ novieTab: true }, false], [{ novieTab: true, novieHears: true }, true]]) {
    await withDom(server, { handler: (rel) => (rel === '/api/features' ? { flags } : undefined) }, async (d) => {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      await boxOf(d, madeUp(), flags);
      await d.settle(60);
      assert.equal(!!speak(d), want);
      assert.equal(!!d.q('[data-novie-send]'), !want);
    });
  }
});

test('nothing of it is stored or logged, and the browser’s own speech recognition is never used', () => {
  const src = path.join(WEB, 'src');
  const files = fs.readdirSync(src, { recursive: true }).filter((f) => /\.(ts|tsx)$/.test(f)).map((f) => [f, fs.readFileSync(path.join(src, f), 'utf8')]);
  const code = (text) => text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
  assert.deepEqual(files.filter(([, text]) => /SpeechRecognition/i.test(code(text))).map(([f]) => f), []);
  assert.deepEqual(files.filter(([, text]) => /getUserMedia/.test(code(text))).map(([f]) => f.replaceAll('\\', '/')), ['v2/data/hearing.ts'], 'one place opens the microphone');
  for (const f of ['src/v2/data/hearing.ts', 'src/v2/lib/plain-sound.ts', 'public/plain-sound-worklet.js']) {
    assert.doesNotMatch(code(fs.readFileSync(path.join(WEB, f), 'utf8')), /localStorage|sessionStorage|indexedDB|safeLocal|safeSession|console\.|caches|Blob|createObjectURL/, f);
  }
});
