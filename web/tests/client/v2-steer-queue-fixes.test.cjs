'use strict';
// Regression tests for faults found in the 2026-12-26 Steer & Queue audit:
// 1. Place 1 (use-steer-queue.ts): stream ending with canAutoDrain=false pauses queue instead of staying unpaused.
// 2. Place 1 (Chat.tsx): unanswered interactive GenUI card blocks auto-drain (verified in Playwright Chromium + WebKit).
// 3. Place 4 (novie-tab.ts): queued item taken back in another tab does not render bogus "Stopped here." in Tab 1.
// 4. Place 4 (novie-tab.ts): taking back two queued items preserves both in tookBack instead of overwriting the first.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const enc = new TextEncoder();
const sseText = (...evs) => evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');
function liveStream() {
  let ctl;
  let closed = false;
  const body = new ReadableStream({
    start(c) { ctl = c; },
    cancel() { closed = true; },
  });
  return {
    response: () => new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }),
    push: (ev) => { if (!closed) try { ctl.enqueue(enc.encode(sseText(ev))); } catch {} },
    end: () => { if (!closed) { closed = true; try { ctl.close(); } catch {} } },
  };
}

test('Fix 1 & 2 (Place 1): stream ending with canAutoDrain=false marks queue paused so later normal send does not silently drain', async () => {
  await withDom(server, { hash: '#/chat/c_pause_fix' }, async (d) => {
    const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness({ streaming, canAutoDrain, turnKey = 't1' }) {
      ctrl = useSteerQueue({
        chatId: 'c_pause_fix',
        enabled: true,
        streaming,
        loading: false,
        canAutoDrain,
        turnKey,
        onSendPrompt: (text) => { sent.push(text); return true; },
        onStopForSteer: async () => 'stopped',
      });
      return null;
    }

    await d.mount(d.React.createElement(Harness, { streaming: true, canAutoDrain: false, turnKey: 't1' }));
    await d.act(async () => { await ctrl.enqueue('Queued during failing stream'); });
    // Stream ends with canAutoDrain=false (e.g., network drop, sleep abort, error, or open GenUI card)
    await d.mount(d.React.createElement(Harness, { streaming: false, canAutoDrain: false, turnKey: 't1' }));
    await d.settle(50);
    assert.equal(sent.length, 0, 'must not auto-drain when canAutoDrain is false');
    assert.equal(ctrl.paused, true, 'queue must flip to paused=true when stream ends with canAutoDrain=false');

    // A later normal manual turn that finishes cleanly must NOT silently drain the paused item
    await d.mount(d.React.createElement(Harness, { streaming: true, canAutoDrain: false, turnKey: 't2' }));
    await d.mount(d.React.createElement(Harness, { streaming: false, canAutoDrain: true, turnKey: 't2' }));
    await d.settle(50);
    assert.equal(sent.length, 0, 'subsequent normal turn must keep queue paused until user clicks Send next');
  });
});

test('Fix 3 & 4 (Place 4): Novie tab handles cross-tab take-back cleanly and keeps multiple tookBack texts', async () => {
  await withDom(server, { hash: '#/agents' }, async (d) => {
    const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts');
    const streams = [];
    const history = [{ message: 'm_1', at: new Date().toISOString(), who: 'him', text: 'First', cut: false, pictures: 0 }];
    let statusObj = { unlocked: true, until: new Date(Date.now() + 3600e3).toISOString(), novie: 'awake', wakes: null, runs: [], approval: null, steer: true, waiting: [], added: [] };
    let seq = 0;
    const deps = {
      fetch: async (url, init = {}) => {
        const p = String(url).replace(/^\/api\/novie-tab/, '');
        if (p === '/status') return json(statusObj);
        if (p.startsWith('/history')) return json({ messages: history, older: null });
        if (p === '/stop') return json({ stopping: true });
        if (p === '/send') {
          const s = liveStream();
          streams.push(s);
          return s.response();
        }
        return json({});
      },
      touch: async () => ({ id: 'k' }),
      uuid: () => `id-${seq += 1}`,
      tab: () => 't1',
      now: () => Date.now(),
      later: () => () => {},
      visible: () => true,
      opening: { take: () => false, still: () => false },
    };
    const tick = async (n = 12) => { for (let i = 0; i < n; i += 1) await new Promise((r) => { setImmediate(r); }); };
    const tab = new NovieTab('qa', deps);
    try {
      await tab.open();
      await tick();

      // Send 4 messages: r_1 active, r_2 / r_3 / r_4 queued
      tab.type('First'); void tab.send(); await tick();
      streams[0].push({ event: 'accepted', run: 'r_1' }); await tick();
      tab.type('Taken by Tab 2'); void tab.send(); await tick();
      streams[1].push({ event: 'accepted', run: 'r_2' }); await tick();
      tab.type('Take back A'); void tab.send(); await tick();
      streams[2].push({ event: 'accepted', run: 'r_3' }); await tick();
      tab.type('Take back B'); void tab.send(); await tick();
      streams[3].push({ event: 'accepted', run: 'r_4' }); await tick();

      // Fix 3: Tab 2 stops r_2 (Tab 1 did NOT call takeBack, so talk.taking === false!)
      streams[1].push({ event: 'reply', run: 'r_2', result: 'stopped', code: null, text: '', cut: false, pictures: 0 });
      streams[1].push({ event: 'end' });
      streams[1].end();
      await tick();

      // Fix 4: User clicks "Take back" (toBox=false) on r_3 ("Take back A"), then on r_4 ("Take back B")
      const waitList = tab.snapshot().waiting;
      const idA = waitList.find((w) => w.text === 'Take back A')?.id;
      const idB = waitList.find((w) => w.text === 'Take back B')?.id;
      assert.ok(idA && idB, 'both A and B should be waiting');
      void tab.takeBack(idA, false); await tick();
      streams[2].push({ event: 'reply', run: 'r_3', result: 'stopped', code: null, text: '', cut: false, pictures: 0 });
      streams[2].push({ event: 'end' });
      streams[2].end();
      await tick();
      void tab.takeBack(idB, false); await tick();
      streams[3].push({ event: 'reply', run: 'r_4', result: 'stopped', code: null, text: '', cut: false, pictures: 0 });
      streams[3].push({ event: 'end' });
      streams[3].end();
      await tick();

      // Finish r_1 cleanly -> r_2 (taken back by Tab 2) must NOT appear in lines as "Stopped here."
      streams[0].push({ event: 'text', add: 'Done.' });
      streams[0].push({ event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Done.', cut: false, pictures: 0 });
      streams[0].push({ event: 'end' });
      streams[0].end();
      await tick(20);

      const snap = tab.snapshot();
      assert.equal(snap.lines.some((l) => l.text === 'Taken by Tab 2'), false, 'Fix 3: item taken back in Tab 2 must not appear in Tab 1 lines');
      assert.equal(snap.lines.some((l) => l.stopped === true), false, 'Fix 3: must not show bogus Stopped here. reply');
      assert.ok(snap.tookBack && snap.tookBack.includes('Take back A') && snap.tookBack.includes('Take back B'), `Fix 4: tookBack must preserve both A and B, got: ${JSON.stringify(snap.tookBack)}`);
    } finally {
      tab.close();
    }
  });
});
