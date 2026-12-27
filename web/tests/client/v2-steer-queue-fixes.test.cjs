'use strict';
// Regression tests for faults found in the 2026-12-26 Steer & Queue audit and review-steer-636a1463.md:
// 1. Place 1 (Chat.tsx + schema.ts + use-steer-queue.ts): ONLY a valid unanswered interactive question card
//    (choices/confirm/form/explainer+tryIt) holds auto-drain (without setting paused=true); display-only
//    and invalid specs do NOT pause; answering or closing the card resumes automatically unless broken or
//    the user paused with Stop; a broken reply with an open question card DOES pause.
// 2. Place 1 (use-steer-queue.ts): stream ending with canAutoDrain=false (and no question hold) pauses queue
//    instead of staying unpaused.
// 3. Place 1 (use-steer-queue.ts): switching away from a streaming chat and back while history reloads
//    (`loading=true`) does NOT falsely pause its queue; once history loads cleanly it drains, and if it
//    finished broken it pauses.
// 4. Place 4 (novie-tab.ts): queued item taken back in another tab neither renders in Tab 1 lines
//    (`l.result === 'stopped'`) nor leaks into Tab 1's box (`snap.draft === ''`); taking back two queued
//    items preserves both in tookBack instead of overwriting the first.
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

const CHAT_ID = 'c_genui_fix';
const CHAT_B = 'c_other_fix';

const CHOICES_SPEC = {
  v: 1,
  nodes: [{
    type: 'choices',
    id: 'pick-color',
    prompt: 'Pick one option',
    mode: 'single',
    options: [
      { id: 'a', label: 'Alpha' },
      { id: 'b', label: 'Beta' },
    ],
  }],
};

const TABLE_SPEC = {
  v: 1,
  nodes: [{
    type: 'table',
    title: 'Summary',
    columns: [{ id: 'k', label: 'Name' }, { id: 'v', label: 'Value' }],
    rows: [['A', '1']],
  }],
};

const CHART_SPEC = {
  v: 1,
  nodes: [{
    type: 'chart',
    kind: 'bar',
    title: 'Metrics',
    xLabel: 'Item',
    yLabel: 'Count',
    points: [{ label: 'A', value: 1 }, { label: 'B', value: 2 }],
  }],
};

const CODE_SPEC = {
  v: 1,
  nodes: [{
    type: 'code',
    title: 'Snippet',
    text: 'const x = 1;',
  }],
};

const EXPLAINER_NO_TRY_SPEC = {
  v: 1,
  nodes: [{
    type: 'explainer',
    heading: 'Note',
    blocks: ['Plain explanation only.'],
  }],
};

const EXPLAINER_WITH_TRY_SPEC = {
  v: 1,
  nodes: [{
    type: 'explainer',
    heading: 'Try it',
    blocks: ['Pick one to continue.'],
    tryIt: {
      type: 'choices',
      id: 'try-pick',
      prompt: 'Choose one',
      mode: 'single',
      options: [{ id: 'a', label: 'Alpha' }, { id: 'b', label: 'Beta' }],
    },
  }],
};

const INVALID_SPEC = { v: 1, nodes: [{ type: 'unknown_widget', nope: true }] };

function makeChatWorld({ chatId = CHAT_ID, holdHistoryB = false, answerRefuseLocked = false, initialHistory } = {}) {
  const streams = new Map();
  const chatPosts = [];
  let releaseHist = () => undefined;
  let histGate = null;
  let holdChatHist = null;
  const historyByChat = new Map([[chatId, initialHistory ?? [
    { role: 'user', content: 'Initial prompt' },
    { role: 'assistant', content: 'Initial reply.' },
  ]], [CHAT_B, [
    { role: 'user', content: 'Other prompt' },
    { role: 'assistant', content: 'Other reply.' },
  ]]]);

  const handler = (rel, method, body, requests) => {
    if (rel === '/api/features') return { flags: { steerQueue: true, generativeUi: true } };
    if (rel === '/api/workspace') return {
      projects: [],
      freeChats: [
        { id: chatId, title: 'Main chat', updatedAt: 3, createdAt: 1 },
        { id: CHAT_B, title: 'Other chat', updatedAt: 2, createdAt: 1 },
      ],
    };
    const histMatch = /^\/api\/chats\/([^/]+)\/history$/.exec(rel);
    if (histMatch) {
      const cid = histMatch[1];
      if (method === 'GET') {
        const respond = () => ({ history: historyByChat.get(cid) ?? [], revision: 'r1' });
        if (holdChatHist === cid && histGate) return histGate.then(respond);
        if (holdHistoryB && cid === CHAT_B) return new Promise(() => undefined);
        return respond();
      }
      if (method === 'POST') {
        if (Array.isArray(body?.history)) historyByChat.set(cid, body.history);
        return { ok: true, revision: `r${requests.length}` };
      }
    }
    if (rel === '/api/models/installed') return [{ name: 'Synthetic-35B', sizeGB: 20, loaded: true, labels: [], maxContext: 32768, suggested: true, chatCapable: true, servable: true }];
    if (rel === '/api/auto-roles') return { configured: true, roles: {}, machineModels: [] };
    if (rel === '/api/providers') return { providers: [] };
    if (rel.split('?')[0] === '/api/reasoning-settings') return { default: 'default', effort: 'default', mode: 'real', admin: true };
    if (rel.startsWith('/api/toolboxes/permitted')) return { mode: 'chat', boxes: [] };
    if (rel.startsWith('/api/tool-approvals')) return { pending: [] };
    if (rel.includes('/context')) return { project: null };
    if (rel === '/api/chat/stop' && method === 'POST') {
      const s = streams.get(body.chatId);
      if (s) s.end();
      return { stopped: !!s };
    }
    if (rel === '/api/chat' && method === 'POST') {
      chatPosts.push({ chatId: body.chatId, message: body.message, uiAnswer: body.uiAnswer });
      if (answerRefuseLocked && body.uiAnswer) {
        return json({ error: 'Already closed.', code: 'uiAnswerUsed' }, 409);
      }
      const s = liveStream();
      streams.set(body.chatId, s);
      return s.response();
    }
    return undefined;
  };

  return {
    handler,
    getStream: (cid = chatId) => streams.get(cid),
    getPosts: () => chatPosts,
    holdHistoryFor(cid) {
      holdChatHist = cid;
      histGate = new Promise((r) => { releaseHist = r; });
    },
    releaseHistory() {
      holdChatHist = null;
      const r = releaseHist;
      histGate = null;
      r();
    },
    setHistory(cid, entries) { historyByChat.set(cid, entries); },
  };
}

async function mountChat(d) {
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/v2/data/use-steer-queue.ts')).resetSteerQueueState();
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(120);
}

async function sendAndQueue(d, w, firstMsg, queuedMsg) {
  const box = d.q('textarea[aria-label="Message"]');
  await d.setValue(box, firstMsg);
  await d.click(d.q('button[aria-label="Send"]'));
  await d.settle(40);
  w.getStream().push({ type: 'delta', text: 'Working...' });
  await d.settle(40);
  await d.setValue(d.q('textarea[aria-label="Message"]'), queuedMsg);
  await d.click(d.q('button[aria-label="Queue message"]'));
  await d.settle(40);
  assert.equal(d.qa('[data-queue-item]').length, 1, 'queued item should be visible');
}

test('Chat.tsx: real question card holds queue without pausing, and resumes when answered', async () => {
  const w = makeChatWorld({ chatId: 'c_q_ans' });
  await withDom(server, { hash: '#/chat/c_q_ans', handler: w.handler }, async (d) => {
    await mountChat(d);
    await sendAndQueue(d, w, 'Show choices', 'Follow up after answer');
    const s1 = w.getStream('c_q_ans');
    s1.push({ type: 'ui', uiId: 'ui_q1', v: 1, spec: CHOICES_SPEC, fallback: 'Pick one option' });
    s1.push({ type: 'done' });
    s1.end();
    await d.settle(120);

    // Must NOT send over open question, AND must NOT flip to "Queue paused"
    assert.equal(w.getPosts().filter((p) => p.message === 'Follow up after answer').length, 0, 'must not auto-drain over open choices card');
    assert.equal(d.qa('[data-queue-item]').length, 1, 'queued item remains waiting');
    const stripText = d.q('[data-queue-strip="true"]').textContent || '';
    assert.match(stripText, /Queued \(1\)/, `open question card must hold without pausing, got: ${stripText}`);

    // Answer the choices card -> turn 2 finishes cleanly -> queued item auto-drains!
    const optBtn = [...d.qa('button')].find((b) => (b.textContent || '').trim() === 'Alpha');
    assert.ok(optBtn, 'Alpha option button should be rendered');
    await d.click(optBtn);
    await d.settle(60);
    const s2 = w.getStream('c_q_ans');
    assert.ok(s2, 'answering card should start turn 2');
    s2.push({ type: 'delta', text: 'Got Alpha.' });
    s2.push({ type: 'done' });
    s2.end();
    await d.settle(150);

    assert.equal(w.getPosts().filter((p) => p.message === 'Follow up after answer').length, 1, 'queue must resume and send once after question card is answered');
    assert.equal(d.qa('[data-queue-item]').length, 0, 'queue strip clears after drain');
  });
});

test('Chat.tsx: question card closed by server (locked) resumes queue automatically', async () => {
  const w = makeChatWorld({ chatId: 'c_q_closed', answerRefuseLocked: true });
  await withDom(server, { hash: '#/chat/c_q_closed', handler: w.handler }, async (d) => {
    await mountChat(d);
    await sendAndQueue(d, w, 'Show choices', 'Follow up after close');
    const s1 = w.getStream('c_q_closed');
    s1.push({ type: 'ui', uiId: 'ui_q2', v: 1, spec: CHOICES_SPEC, fallback: 'Pick one option' });
    s1.push({ type: 'done' });
    s1.end();
    await d.settle(120);
    assert.equal(w.getPosts().filter((p) => p.message === 'Follow up after close').length, 0);
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queued \(1\)/);

    const optBtn = [...d.qa('button')].find((b) => (b.textContent || '').trim() === 'Beta');
    assert.ok(optBtn, 'Beta option button should be rendered');
    await d.click(optBtn);
    await d.settle(150);

    assert.equal(w.getPosts().filter((p) => p.message === 'Follow up after close').length, 1, 'queue must resume once card closes as locked');
  });
});

test('Chat.tsx: user Stop pause stays paused even when question card is answered', async () => {
  const w = makeChatWorld({ chatId: 'c_q_stop' });
  await withDom(server, { hash: '#/chat/c_q_stop', handler: w.handler }, async (d) => {
    await mountChat(d);
    await sendAndQueue(d, w, 'Ask first', 'Must stay paused');
    await d.click(d.q('button[aria-label="Stop generating"]'));
    await d.settle(80);
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queue paused \(1\)/);

    // Send a manual message returning a question card, then answer it
    await d.setValue(d.q('textarea[aria-label="Message"]'), 'Show card');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(40);
    const s2 = w.getStream('c_q_stop');
    s2.push({ type: 'ui', uiId: 'ui_q3', v: 1, spec: CHOICES_SPEC, fallback: 'Pick one option' });
    s2.push({ type: 'done' });
    s2.end();
    await d.settle(80);
    const optBtn = [...d.qa('button')].find((b) => (b.textContent || '').trim() === 'Alpha');
    assert.ok(optBtn);
    await d.click(optBtn);
    await d.settle(60);
    const s3 = w.getStream('c_q_stop');
    s3.push({ type: 'delta', text: 'Done.' });
    s3.push({ type: 'done' });
    s3.end();
    await d.settle(120);

    assert.equal(w.getPosts().filter((p) => p.message === 'Must stay paused').length, 0, 'user Stop pause must stay paused after answering card');
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queue paused \(1\)/);
  });
});

test('schema.ts: asksQuestion distinguishes interactive cards from display-only cards', async () => {
  await withDom(server, { hash: '#/chat' }, async (d) => {
    const { validateSpec, asksQuestion, specAsksQuestion } = await d.ssr('/src/v2/genui/schema.ts');
    const expTry = validateSpec(EXPLAINER_WITH_TRY_SPEC, { experimental: true });
    const expPlain = validateSpec(EXPLAINER_NO_TRY_SPEC, { experimental: true });
    const codeOk = validateSpec(CODE_SPEC, { experimental: true });
    assert.equal(expTry.ok && asksQuestion(expTry.spec), true, 'explainer with tryIt asks a question');
    assert.equal(expPlain.ok && asksQuestion(expPlain.spec), false, 'plain explainer does not ask a question');
    assert.equal(codeOk.ok && asksQuestion(codeOk.spec), false, 'code card does not ask a question');
    assert.equal(specAsksQuestion(CHOICES_SPEC), true, 'choices card asks a question');
    assert.equal(specAsksQuestion(TABLE_SPEC), false, 'table card does not ask a question');
    assert.equal(specAsksQuestion(CHART_SPEC), false, 'chart card does not ask a question');
    assert.equal(specAsksQuestion(INVALID_SPEC), false, 'invalid card does not ask a question');
    // Format-1 validator rejects experimental components so Renderer draws fallback text, not a question card:
    assert.equal(specAsksQuestion(CODE_SPEC), false);
    assert.equal(specAsksQuestion(EXPLAINER_WITH_TRY_SPEC), false);
  });
});

for (const [label, spec, expectValid] of [
  ['table (display-only)', TABLE_SPEC, true],
  ['chart (display-only)', CHART_SPEC, true],
  ['code (fallback in format 1)', CODE_SPEC, false],
  ['plain explainer (fallback in format 1)', EXPLAINER_NO_TRY_SPEC, false],
  ['invalid spec (fallback)', INVALID_SPEC, false],
]) {
  test(`Chat.tsx: ${label} GenUI card does NOT pause or block auto-drain`, async () => {
    const cid = `c_d_${label.replace(/[^a-z0-9]/gi, '_').slice(0, 12)}`;
    const w = makeChatWorld({ chatId: cid });
    await withDom(server, { hash: `#/chat/${cid}`, handler: w.handler }, async (d) => {
      const { validateSpec } = await d.ssr('/src/v2/genui/schema.ts');
      assert.equal(validateSpec(spec).ok, expectValid, `${label} fixture validity mismatch`);
      await mountChat(d);
      await sendAndQueue(d, w, 'Show data', 'Follow up after data');
      const s1 = w.getStream(cid);
      s1.push({ type: 'ui', uiId: `ui_${cid}`, v: 1, spec, fallback: 'Data fallback' });
      s1.push({ type: 'done' });
      s1.end();
      await d.settle(150);

      assert.equal(w.getPosts().filter((p) => p.message === 'Follow up after data').length, 1, `${label} card must not hold or pause the queue`);
      assert.equal(d.qa('[data-queue-item]').length, 0);
    });
  });
}

test('Chat.tsx: open question card on a stopped/errored reply DOES pause the queue', async () => {
  const w = makeChatWorld({ chatId: 'c_q_err' });
  await withDom(server, { hash: '#/chat/c_q_err', handler: w.handler }, async (d) => {
    await mountChat(d);
    await sendAndQueue(d, w, 'Show broken card', 'Wait after break');
    const s1 = w.getStream('c_q_err');
    s1.push({ type: 'ui', uiId: 'ui_qerr', v: 1, spec: CHOICES_SPEC, fallback: 'Pick one option' });
    s1.push({ type: 'error', text: 'Something broke.' });
    s1.end();
    await d.settle(120);

    assert.equal(w.getPosts().filter((p) => p.message === 'Wait after break').length, 0);
    assert.match(d.q('[data-queue-strip="true"]').textContent || '', /Queue paused \(1\)/, 'error on reply with question card must pause queue');
  });
});

test('useSteerQueue: stream ending with canAutoDrain=false (no question hold) marks queue paused', async () => {
  await withDom(server, { hash: '#/chat/c_pause_fix' }, async (d) => {
    const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness({ streaming, canAutoDrain, holdAutoDrain = false, turnKey = 't1' }) {
      ctrl = useSteerQueue({
        chatId: 'c_pause_fix',
        enabled: true,
        streaming,
        loading: false,
        canAutoDrain,
        holdAutoDrain,
        turnKey,
        onSendPrompt: (text) => { sent.push(text); return true; },
        onStopForSteer: async () => 'stopped',
      });
      return null;
    }

    await d.mount(d.React.createElement(Harness, { streaming: true, canAutoDrain: false, turnKey: 't1' }));
    await d.act(async () => { await ctrl.enqueue('Queued during failing stream'); });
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

test('useSteerQueue: switching back while history reloads (loading=true) does not pause a cleanly finished chat', async () => {
  await withDom(server, { hash: '#/chat/c_switch_clean' }, async (d) => {
    const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness({ chatId, streaming, loading, canAutoDrain, turnKey }) {
      ctrl = useSteerQueue({
        chatId,
        enabled: true,
        streaming,
        loading,
        canAutoDrain,
        turnKey,
        onSendPrompt: (text) => { sent.push({ chatId, text }); return true; },
        onStopForSteer: async () => 'stopped',
      });
      return null;
    }

    // Chat A is streaming with a queued item
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_clean', streaming: true, loading: false, canAutoDrain: false, turnKey: 'a1' }));
    await d.act(async () => { await ctrl.enqueue('Wait for reload'); });
    // Switch to Chat B
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_b', streaming: false, loading: false, canAutoDrain: true, turnKey: 'b1' }));
    await d.settle(30);
    // Switch back to Chat A while its history is still loading (lastReply undefined -> canAutoDrain=false)
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_clean', streaming: false, loading: true, canAutoDrain: false, turnKey: 'a_empty' }));
    await d.settle(30);
    assert.equal(ctrl.paused, false, 'loading=true must not falsely pause the queue');
    assert.equal(sent.length, 0, 'must not drain while loading=true');

    // History arrives cleanly -> queue drains automatically!
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_clean', streaming: false, loading: false, canAutoDrain: true, turnKey: 'a2' }));
    await d.settle(50);
    assert.equal(sent.length, 1, 'queue must drain once clean history finishes loading');
    assert.equal(sent[0].text, 'Wait for reload');
  });
});

test('useSteerQueue: switching back while history reloads pauses once broken history finishes loading', async () => {
  await withDom(server, { hash: '#/chat/c_switch_broken' }, async (d) => {
    const { useSteerQueue, resetSteerQueueState } = await d.ssr('/src/v2/data/use-steer-queue.ts');
    resetSteerQueueState();
    const sent = [];
    let ctrl;
    function Harness({ chatId, streaming, loading, canAutoDrain, turnKey }) {
      ctrl = useSteerQueue({
        chatId,
        enabled: true,
        streaming,
        loading,
        canAutoDrain,
        turnKey,
        onSendPrompt: (text) => { sent.push({ chatId, text }); return true; },
        onStopForSteer: async () => 'stopped',
      });
      return null;
    }

    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_broken', streaming: true, loading: false, canAutoDrain: false, turnKey: 'a1' }));
    await d.act(async () => { await ctrl.enqueue('Stay paused if broken'); });
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_b2', streaming: false, loading: false, canAutoDrain: true, turnKey: 'b1' }));
    await d.settle(30);
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_broken', streaming: false, loading: true, canAutoDrain: false, turnKey: 'a_empty' }));
    await d.settle(30);
    assert.equal(ctrl.paused, false, 'loading=true must not pause prematurely');

    // History arrives showing a stopped/errored reply -> NOW it pauses!
    await d.mount(d.React.createElement(Harness, { chatId: 'c_switch_broken', streaming: false, loading: false, canAutoDrain: false, turnKey: 'a2' }));
    await d.settle(50);
    assert.equal(ctrl.paused, true, 'must pause once broken history finishes loading');
    assert.equal(sent.length, 0);
  });
});

test('Fix 3 & 4 (Place 4): Novie tab handles cross-tab take-back cleanly (no line, no draft leak) and keeps multiple tookBack texts', async () => {
  await withDom(server, { hash: '#/agents' }, async (d) => {
    const { NovieTab } = await d.ssr('/src/v2/data/novie-tab.ts');
    const streams = [];
    const history = [{ message: 'm_1', at: new Date().toISOString(), who: 'him', text: 'First', cut: false, pictures: 0 }];
    const statusObj = { unlocked: true, until: new Date(Date.now() + 3600e3).toISOString(), novie: 'awake', wakes: null, runs: [], approval: null, steer: true, waiting: [], added: [] };
    let seq = 0;
    const deps = {
      fetch: async (url) => {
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

      // Tab 2 stops r_2 (Tab 1 did NOT call takeBack, so talk.taking === false!)
      streams[1].push({ event: 'reply', run: 'r_2', result: 'stopped', code: null, text: '', cut: false, pictures: 0 });
      streams[1].push({ event: 'end' });
      streams[1].end();
      await tick();

      // User clicks "Take back" (toBox=false) on r_3 ("Take back A"), then on r_4 ("Take back B")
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

      // Finish r_1 cleanly
      streams[0].push({ event: 'text', add: 'Done.' });
      streams[0].push({ event: 'reply', run: 'r_1', result: 'completed', code: null, text: 'Done.', cut: false, pictures: 0 });
      streams[0].push({ event: 'end' });
      streams[0].end();
      await tick(20);

      const snap = tab.snapshot();
      assert.equal(snap.lines.some((l) => l.text === 'Taken by Tab 2'), false, 'item taken back in Tab 2 must not appear in Tab 1 lines');
      assert.equal(snap.lines.some((l) => l.result === 'stopped'), false, 'must not show bogus stopped reply');
      assert.equal(snap.draft, '', 'item taken back in Tab 2 must not be put into Tab 1 draft box');
      assert.ok(snap.tookBack && snap.tookBack.includes('Take back A') && snap.tookBack.includes('Take back B'), `tookBack must preserve both A and B, got: ${JSON.stringify(snap.tookBack)}`);
    } finally {
      tab.close();
    }
  });
});
