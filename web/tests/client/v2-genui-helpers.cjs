'use strict';
// Shared by the v2-genui-render / -answer / -replay tests: a chat world for the jsdom harness that serves the `generativeUi` switch, cards in
// the `ui` event shape Backend B4 plans ({type, uiId, v, spec, fallback, index, untrusted?}) and card answers on /api/chat (B6).
const assert = require('node:assert/strict');
const { json } = require('./v2-dom-harness.cjs');

const PROJECT = { id: 'p1', name: 'Kitchen', goal: '', instructions: '', memories: [], files: [], chats: [{ id: 'c1', title: 'Dinners', updatedAt: 1, createdAt: 1 }], createdAt: 1, updatedAt: 1 };
const enc = new TextEncoder();
const sseText = (...evs) => evs.map((e) => `data: ${JSON.stringify(e)}\n\n`).join('');
const sse = (...evs) => new Response(sseText(...evs), { status: 200, headers: { 'content-type': 'text/event-stream' } });
/** A reply stream the test feeds by hand: `push(event)`, `end()`. */
function liveStream() {
  let ctl;
  const body = new ReadableStream({ start(c) { ctl = c; } });
  return {
    response: () => new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }),
    push: (ev) => ctl.enqueue(enc.encode(sseText(ev))),
    end: () => { try { ctl.close(); } catch { /* already closed */ } },
  };
}

const SPECS = {
  choices: { v: 1, nodes: [{ type: 'choices', id: 'pick', mode: 'single', prompt: 'Which layout first?', options: [{ id: 'a', label: 'f16 on card 2', description: 'Fastest' }, { id: 'b', label: 'Spill to RAM' }, { id: 'c', label: 'Compaction' }] }] },
  multi: { v: 1, nodes: [{ type: 'choices', id: 'many', mode: 'multi', prompt: 'Which checks?', submitLabel: 'Run these', options: [{ id: 'speed', label: 'Speed' }, { id: 'mem', label: 'Memory' }, { id: 'acc', label: 'Accuracy' }] }] },
  confirm: { v: 1, nodes: [{ type: 'confirm', id: 'ask', question: 'Shall I restart the worker?', rows: [{ key: 'Container', value: 'qa-worker' }], yesLabel: 'Go ahead', noLabel: 'Not now' }] },
  form: { v: 1, nodes: [{ type: 'form', id: 'cfg', title: 'Run settings', submitLabel: 'Start run', fields: [
    { id: 'name', kind: 'text', label: 'Run name', required: true }, { id: 'ctx', kind: 'number', label: 'Context', min: 8, max: 262 },
    { id: 'model', kind: 'select', label: 'Model', options: [{ id: 'q', label: 'Synthetic-27B' }, { id: 'f', label: 'Synthetic-Flash' }] },
    { id: 'kv', kind: 'checkbox', label: 'Keep KV in f16' }, { id: 'notes', kind: 'longtext', label: 'Notes' }, { id: 'when', kind: 'date', label: 'Start day' }] }] },
  table: { v: 1, nodes: [{ type: 'table', title: 'GPU memory', columns: [{ id: 'c', label: 'Card' }, { id: 'v', label: 'VRAM' }], rows: [['B50 #1', '16 GB'], ['See https://example.com/x', '-']] }] },
  chart: { v: 1, nodes: [{ type: 'chart', title: 'Speed', kind: 'bar', xLabel: 'Quant', yLabel: 'tok/s', unit: 'tok/s', points: [{ label: 'Q8', value: 31 }, { label: 'Q4', value: 52 }] }] },
  keyvalue: { v: 1, nodes: [{ type: 'keyvalue', title: 'Worker', rows: [{ key: 'Name', value: 'qa-worker' }, { key: 'State', value: 'unhealthy' }] }] },
  progress: { v: 1, nodes: [{ type: 'progress', title: 'Release', steps: [{ label: 'Build', state: 'done' }, { label: 'Deploy', state: 'active' }, { label: 'Smoke test', state: 'pending' }] }] },
  checklist: { v: 1, nodes: [{ type: 'checklist', id: 'pack', title: 'Pack', items: [{ id: '1', label: 'Tent', checked: true }, { id: '2', label: 'Stove' }] }] },
  diagram: { v: 1, nodes: [{ type: 'diagram', title: 'Request flow', nodes: [{ id: 'u', label: 'Browser' }, { id: 'w', label: 'Web server' }, { id: 'm', label: 'Model' }], edges: [{ from: 'u', to: 'w' }, { from: 'w', to: 'm', label: 'question' }, { from: 'm', to: 'u' }] }] },
  bad: { v: 1, nodes: [{ type: 'form', id: 'x', fields: [{ id: 'a', kind: 'text', label: '<img src=x onerror=alert(1)>' }], injected: true }] },
};
const FALLBACK = { choices: 'Which layout first?\n1. f16 on card 2\n2. Spill to RAM\n3. Compaction', confirm: 'Shall I restart the worker? (yes/no)\nContainer: qa-worker', form: 'Run settings\n- Run name', table: 'Card    VRAM\nB50 #1  16 GB', chart: 'Q8: 31 tok/s\nQ4: 52 tok/s', keyvalue: 'Name: qa-worker', progress: '[done] Build', multi: '1. Speed\n2. Memory\n3. Accuracy', bad: 'Plain **text** for a refused card' };
/** The shared answer fixtures (tests/fixtures/genui/spec-v1/answers): a card and an answer to it, as the server takes or refuses it. */
const answerFixture = (name) => JSON.parse(require('node:fs').readFileSync(require('node:path').join(__dirname, '../fixtures/genui/spec-v1/answers', `${name}.json`), 'utf8'));
/** The `ui` event for a card of `kind` (uiId `ui_<kind>`). */
const uiEvent = (kind, extra = {}) => ({ type: 'ui', uiId: `ui_${kind}`, v: 1, spec: SPECS[kind], fallback: FALLBACK[kind], index: 0, ...extra });
/** The saved form of the same card. */
const savedUi = (kind) => ({ v: 1, uiId: `ui_${kind}`, spec: SPECS[kind], fallback: FALLBACK[kind] });

/** A chat world. `chat(body, n)` answers the n-th POST /api/chat (from 1); `saved` is the stored transcript; `flag` the switch. */
function world({ flag = true, saved = [], chat }) {
  return (rel, method, body, requests) => {
    if (rel === '/api/features') return { flags: { generativeUi: flag } };
    if (rel === '/api/workspace') return { projects: [PROJECT], freeChats: [] };
    if (rel === '/api/chats/c1/history' && method === 'GET') return { history: saved, revision: 'r1' };
    if (rel === '/api/chats/c1/history' && method === 'POST') return { ok: true, revision: `r${requests.length}` };
    if (rel === '/api/chat') return chat(body, requests.filter((r) => r.url === '/api/chat').length);
    if (rel.startsWith('/api/tool-approvals?')) return { pending: [] };
    if (rel.startsWith('/api/tool-approvals/')) return { ok: true };
    if (rel.includes('/context-window')) return json({ error: 'none' }, 404);
    if (rel.includes('/context')) return { project: null };
    return undefined;
  };
}

async function mountChat(d) {
  // Each test starts with no reply streaming in the page's chat store (a test that fails mid-stream must not leak into the next).
  (await d.ssr('/src/v2/data/chat-streams.ts')).resetChatStreams();
  (await d.ssr('/src/v2/data/chat-draft.ts')).resetDraftClaim();
  (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
  const { ChatSurface } = await d.ssr('/src/v2/surfaces/Chat.tsx');
  const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
  await d.mount(d.React.createElement(WorkspaceProvider, null, d.React.createElement(ChatSurface)));
  await d.settle(250);
}
async function sendText(d, text) {
  await d.setValue(d.qa('textarea[aria-label="Message"]')[0], text);
  await d.click(d.qa('button[aria-label="Send"]')[0]);
  await d.settle(200);
}
/** Waits for `check()` to be truthy; a miss is an assertion failure (never a timeout or a TypeError). */
async function until(d, check, what, timeout = 8000) {
  let v;
  try { v = await d.waitFor(() => { try { return check(); } catch { return false; } }, { timeout, what }); } catch { v = false; }
  assert.ok(v, `expected ${what}`);
  return v;
}
const chatPosts = (d) => d.requests.filter((r) => r.method === 'POST' && r.url === '/api/chat');
const approvalPosts = (d) => d.requests.filter((r) => r.method === 'POST' && r.url.startsWith('/api/tool-approvals'));
const card = (d, kind) => d.qa(`[data-genui="ui_${kind}"]`)[0];
const statusOf = (d, kind) => (d.qa(`[data-genui="ui_${kind}"] [data-genui-status]`)[0] || {}).textContent || '';
const errorOf = (d, kind) => (d.qa(`[data-genui="ui_${kind}"] [data-genui-error]`)[0] || {}).textContent || '';
/** The card's own controls: never the folded line, which only opens and closes the card. */
const buttonsOf = (d, kind) => d.qa(`[data-genui="ui_${kind}"] button:not([data-genui-fold])`);
/** The one line an answered (or no longer answerable) card folds to. */
const foldOf = (d, kind) => d.qa(`[data-genui="ui_${kind}"] [data-genui-fold]`)[0];
/** Opens a folded card, after checking that it was folded: no part of the card is drawn. */
async function unfold(d, kind) {
  const f = foldOf(d, kind);
  assert.ok(f, `the ${kind} card has a folded line`);
  assert.equal(f.getAttribute('aria-expanded'), 'false', 'folded');
  assert.equal(d.qa(`[data-genui="ui_${kind}"] :is(fieldset, form, section, input)`).length, 0, 'folded: nothing of the card is drawn');
  await d.click(f);
  assert.equal(foldOf(d, kind).getAttribute('aria-expanded'), 'true');
  assert.ok(d.w.document.getElementById(foldOf(d, kind).getAttribute('aria-controls')), 'the line names what it opens');
}
/** Every control of the opened card is off, and there is at least one. */
const lockedOpen = (d, kind) => { const all = d.qa(`[data-genui="ui_${kind}"] :is(button:not([data-genui-fold]), input, select, textarea)`); return all.length > 0 && all.every((b) => b.disabled); };
/** A card button by its label (an option's description, drawn under its label, is not part of the match). */
const buttonText = (d, kind, text) => buttonsOf(d, kind).find((b) => b.textContent.trim() === text || (b.querySelector('[dir="auto"]') || {}).textContent === text);
/** The last history save the page made, as entries. */
const lastSave = (d) => { const s = d.requests.filter((r) => r.method === 'POST' && r.url === '/api/chats/c1/history'); return s.length ? s[s.length - 1].body.history || s[s.length - 1].body : []; };

module.exports = { answerFixture, PROJECT, SPECS, FALLBACK, sse, liveStream, uiEvent, savedUi, world, mountChat, sendText, until, chatPosts, approvalPosts, card, statusOf, errorOf, buttonsOf, foldOf, unfold, lockedOpen, buttonText, lastSave, json };
