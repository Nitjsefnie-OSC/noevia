'use strict';
// No microphone may be open while Novie's box says that it is off (src/v2/data/hearing.ts), in no step and by no way out. A made-up browser whose steps end when a
// test says so; the page's own code opens and shuts it. The first part is the reviewer's own test of #4614, which was red before.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const tick = async (n = 12) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };
const never = () => new Promise(() => {});
const now = async () => {};

/** `ask`, `module` and `resume` are what the browser does in each step; `tracks` and `contexts` are all that was ever opened. */
function browser(d, steps = {}) {
  const b = { ask: now, module: now, resume: now, tracks: [], contexts: [], ...steps };
  const track = () => { const t = { live: true, onended: null, stop() { this.live = false; } }; b.tracks.push(t); return t; };
  Object.defineProperty(d.w.navigator, 'mediaDevices', { configurable: true, value: { getUserMedia: async () => { await b.ask(); const t = track(), u = track(); return { getTracks: () => [t, u] }; } } });
  const saved = [global.AudioContext, global.AudioWorkletNode];
  global.AudioContext = class {
    constructor() { this.sampleRate = 48000; this.state = 'running'; this.destination = {}; b.contexts.push(this); this.audioWorklet = { addModule: () => b.module() }; }
    resume() { return b.resume(); }
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; }
    async close() { this.state = 'closed'; }
  };
  global.AudioWorkletNode = class { constructor() { const n = this; this.port = { onmessage: null, postMessage() { if (b.mute) return; n.port.onmessage?.({ data: new Float32Array(48000).fill(0.1) }); n.port.onmessage?.({ data: null }); } }; } connect() {} disconnect() {} };
  b.live = () => b.tracks.filter((t) => t.live).length;
  b.closed = () => b.contexts.every((c) => c.state === 'closed');
  b.back = () => { [global.AudioContext, global.AudioWorkletNode] = saved; };
  return b;
}
const held = () => { const h = {}; h.step = () => new Promise((r) => { h.go = r; }); return h; };

// ── The reviewer's ────────────────────────────────────────────────────────────────────────────

for (const [slow, set] of [['the sound file still loading', { module: never }], ['resume() still pending', { resume: never }]]) {
  for (const way of ['cancel', 'hidden']) {
    test(`${slow}, then ${way}: the open microphone is shut`, async () => {
      await withDom(server, {}, async (d) => {
        const b = browser(d, set);
        try {
          const { Hearing } = await d.ssr('/src/v2/data/hearing.ts');
          const it = new Hearing(async () => ({ text: 'x' }), () => {});
          void it.start();
          await tick();
          assert.equal(b.live(), 2, 'control: the browser has opened it');
          assert.equal(it.snapshot().at, 'asking', 'control: the page does not say that it listens');
          it[way]();
          assert.deepEqual([it.snapshot().at, b.live(), b.closed()], ['off', 0, true], 'within the call itself');
        } finally { b.back(); }
      });
    });
  }
}

// ── Every step, every way out, in the page ────────────────────────────────────────────────────

const STEPS = ['asking', 'module', 'resume', 'listening', 'writing'];
const soon = () => new Date(Date.now() + 300000).toISOString();
const key = (d) => d.act(async () => { d.q('[data-novie-box]').dispatchEvent(new d.w.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); });
const WAYS = {
  Cancel: ({ d }) => d.click(d.q('[data-novie-hear-cancel]')),
  Escape: ({ d }) => key(d),
  'a hidden page': ({ d }) => d.act(async () => { Object.defineProperty(d.w.document, 'visibilityState', { value: 'hidden', configurable: true }); d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }),
  'another page of Noevia': ({ d }) => d.mount(d.React.createElement('p', null, 'elsewhere')),
  'a reload': ({ d }) => d.act(async () => { d.w.dispatchEvent(new d.w.Event('pagehide')); }),
  'a lock': ({ d, tab }) => d.act(async () => { tab.lock(); }),
  'a sign-out': ({ d, tab }) => d.act(async () => { tab.close(); await d.mount(d.React.createElement('p', null, 'sign in')); }),
  'her answer beginning': ({ d, tab }) => d.act(async () => { tab.set({ live: { run: 'r', text: '', aside: '', tool: null, asleepUntil: null, stopping: false, attached: true, lost: false } }); }),
};
/** What he said so far is kept by these two, once it listened. */
const KEEPS = ['a hidden page', 'her answer beginning'];

for (const step of STEPS) {
  test(`${step}: every way out shuts the microphone at once, and nothing opens it afterwards`, async () => {
    for (const [how, leave] of Object.entries(WAYS)) {
      await withDom(server, { handler: (rel) => (rel === '/api/features' ? { flags: { novieTab: true, novieHears: true } } : undefined) }, async (d) => {
        const wait = held(), b = browser(d, step === 'asking' ? { ask: wait.step } : ['module', 'resume'].includes(step) ? { [step]: wait.step } : {});
        try {
          (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
          const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts');
          const { Box } = await d.ssr('/src/v2/surfaces/NovieChat.tsx');
          const heard = [];
          const tab = new NovieTab('u1', {
            fetch: async (url) => {
              if (url.endsWith('/hear')) { heard.push(url); if (step === 'writing') await wait.step(); return new Response(JSON.stringify({ text: 'Hello' })); }
              return new Response(JSON.stringify(url.endsWith('/status') ? { unlocked: true, until: soon(), novie: 'awake', wakes: null, runs: [], approval: null } : { messages: [], older: null }));
            },
            touch: async () => ({}), uuid: () => 'id', tab: () => 't1', now: () => Date.now(), later: () => () => {}, visible: () => true, opening: { take: () => false, still: () => false },
          });
          await tab.open();
          const Page = () => { const state = d.React.useSyncExternalStore(tab.subscribe, tab.snapshot, tab.snapshot); return state.at === 'open' ? d.React.createElement(Box, { state, tab }) : d.React.createElement('p', null, 'locked'); };
          await d.mount(d.React.createElement(Page));
          await d.settle(60);
          const at = () => d.q('[data-novie-hears]')?.dataset.novieHears ?? 'gone';
          // Whatever is drawn, at any moment: "off" and an open microphone never go together.
          const lies = [];
          const watch = new d.w.MutationObserver(() => { if (at() === 'off' && b.live()) lies.push(at()); });
          watch.observe(d.w.document.body, { attributes: true, childList: true, subtree: true });
          await d.click(d.q('[data-novie-speak]'));
          await d.act(() => tick());
          if (step === 'writing') { await d.click(d.q('[data-novie-speak]')); await d.act(() => tick()); }
          assert.equal(at(), ['module', 'resume'].includes(step) ? 'asking' : step, `${how}: control: the step is reached`);
          assert.equal(b.live(), ['asking', 'writing'].includes(step) ? 0 : 2, `${how}: control: what is open in this step`);
          assert.equal(!!d.q('[data-novie-hear-cancel]'), true, `${how}: Cancel is there`);
          await leave({ d, tab });
          assert.equal(b.live(), 0, `${how}: shut at once`);
          wait.go?.();
          await d.settle(40);
          assert.deepEqual([b.live(), b.closed(), lies], [0, true, []], `${how}: and shut it stays`);
          const keeps = step === 'writing' ? KEEPS.includes(how) : step === 'listening' && KEEPS.includes(how);
          assert.equal(tab.snapshot().draft, keeps ? 'Hello' : '', `${how}: his words`);
          assert.equal(heard.length, step === 'writing' || keeps ? 1 : 0, `${how}: what went to his machine`);
          watch.disconnect();
        } finally { b.back(); }
      });
    }
  });
}

test('getting ready takes too long, or the device goes meanwhile: shut, and said', async () => {
  for (const [how, set, act] of [
    ['no end', { module: never }, null], ['no end', { resume: never }, null],
    ['taken away', { module: never }, (b) => b.tracks[1].onended()], ['taken away', { resume: never }, (b) => b.tracks[1].onended()],
    ['a step that fails', { module: async () => { throw new Error('404'); } }, null], ['a step that fails', { resume: async () => { throw new Error('no'); } }, null],
  ]) {
    await withDom(server, {}, async (d) => {
      const b = browser(d, set), said = [];
      const { Hearing, READY } = await d.ssr('/src/v2/data/hearing.ts');
      const was = READY.ms;
      READY.ms = how === 'no end' ? 30 : 60_000;
      try {
        const it = new Hearing(async () => ({ text: 'x' }), () => {});
        it.subscribe(() => said.push([it.snapshot().at, b.live()]));
        const done = it.start();
        await tick();
        if (act) { assert.equal(b.live(), 2, 'control: open'); act(b); }
        await done;
        assert.deepEqual([it.snapshot().at, it.snapshot().why, b.live(), b.closed()], ['off', how === 'a step that fails' ? 'cannot' : 'not_ready', 0, true], how);
        assert.ok(said.every(([at, live]) => at !== 'off' || live === 0), `${how}: ${JSON.stringify(said)}`);
      } finally { READY.ms = was; b.back(); }
    });
  }
});

test('Stop: the microphone is shut within the press, also when the audio thread never gives its last piece', async () => {
  await withDom(server, {}, async (d) => {
    const b = browser(d, { mute: true }), said = [];
    try {
      const { Hearing } = await d.ssr('/src/v2/data/hearing.ts');
      const it = new Hearing(async () => ({ text: 'x' }), () => {});
      await it.start();
      assert.deepEqual([it.snapshot().at, b.live()], ['listening', 2], 'control: open');
      it.subscribe(() => said.push([it.snapshot().at, b.live()]));
      const done = it.finish();
      assert.deepEqual([it.snapshot().at, b.live(), said], ['writing', 0, [['writing', 0]]], 'within the press itself');
      await done;
      assert.deepEqual([b.live(), b.closed()], [0, true]);
    } finally { b.back(); }
  });
});

test('Cancel and a new press while the browser still asks: the late yes to the first is shut, the second listens', async () => {
  await withDom(server, {}, async (d) => {
    const goes = [], b = browser(d, { ask: () => new Promise((r) => { goes.push(r); }) });
    try {
      const { Hearing } = await d.ssr('/src/v2/data/hearing.ts');
      const it = new Hearing(async () => ({ text: 'x' }), () => {});
      void it.start();
      await tick();
      it.cancel();
      void it.start();
      await tick();
      goes[0]();
      await tick();
      assert.deepEqual([it.snapshot().at, b.tracks.length, b.live()], ['asking', 2, 0]);
      goes[1]();
      await tick();
      assert.deepEqual([it.snapshot().at, b.live()], ['listening', 2]);
      it.cancel();
      assert.deepEqual([b.live(), b.closed()], [0, true]);
    } finally { b.back(); }
  });
});
