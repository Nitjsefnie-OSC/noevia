'use strict';
// What allows waits for the beginning and the end of the request on every card that asks (Security, Dec 24, 2026): Chat's own cards, saving a page, the three cards of Agents and the
// browser's task. The rule itself: v2-seen-to-the-end.test.cjs. Decline never waits, and "It goes on below" leads to the end by Tab and Enter.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

const V2 = path.join(__dirname, '../../src/v2');
let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

/** `draw` puts a card on the page whose end is held back until `look(true)`. */
const card = (draw, fn) => withDom(server, { role: 'admin', handler: (rel) => (rel.startsWith('/api/spaces') ? { spaces: [{ id: 's1', name: 'Garden' }] } : undefined) }, async (d) => {
  const before = globalThis.IntersectionObserver;
  const watching = new Set();
  globalThis.IntersectionObserver = class { constructor(cb) { this.cb = cb; } observe(el) { this.el = el; watching.add(this); } unobserve() {} disconnect() { watching.delete(this); } };
  try {
    const got = [];
    await d.mount(await draw(d, got));
    await d.waitFor(() => d.q('[data-approval="open"]'), { what: 'the card (saving a page is loaded late)' });
    await d.settle(60);
    const b = (re) => [...d.q('[data-approval="open"]').querySelectorAll('button')].filter((x) => re.test(x.textContent));
    await fn(d, { got, allow: () => b(/^(Approve|Allow)/), no: () => b(/^(Deny|Decline)/)[0], way: () => d.q('[data-question-more]'), look: (yes, only = '*') => d.act(async () => { for (const o of [...watching]) if (o.el.matches(only)) o.cb([{ isIntersecting: yes, target: o.el }]); }) });
  } finally { globalThis.IntersectionObserver = before; }
});

const chat = (call) => async (d, got) => { const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx'); return d.React.createElement(ToolCalls, { calls: [{ status: 'pending', approvalId: 'a1', ...call }], onDecide: (id, x) => got.push([id, x]) }); };
const CARDS = {
  'Chat, a tool': [chat({ name: 'write_file', args: '{"path":"a.md","content":"one"}', target: 'a.md' }), 2],
  'Chat, saving a page': [chat({ name: 'space_page_save', args: JSON.stringify({ spaceId: 's1', title: 'T', content: 'one' }), once: true }), 1],
};
for (const [name, [draw, many]] of Object.entries(CARDS)) {
  test(`${name}: nothing allows before its beginning and its end were in view, declining always works`, async () => {
    await card(draw, async (d, w) => {
      assert.equal(w.allow().length, many);
      assert.ok(w.allow().every((x) => x.disabled), 'nobody has looked yet');
      assert.equal(w.way(), null, 'and nothing is said yet');
      await w.look(false);
      assert.ok(w.allow().every((x) => x.disabled && x.getAttribute('aria-describedby') === w.way().id), 'off, and the way there is named');
      assert.equal(w.no().disabled, false);
      assert.ok(w.way().compareDocumentPosition(w.no()) & 4, 'by Tab the way comes before the answers');
      let led = 0; d.w.HTMLElement.prototype.scrollIntoView = function () { if (this.hasAttribute('data-request-end')) led += 1; };
      w.way().focus(); await d.click(w.way());
      assert.equal(led, 1);
      assert.equal(d.w.document.activeElement, d.q('[data-approval="open"]'), 'the focus stays with the card');
      await w.look(true, '[data-request-end]');
      assert.ok(w.allow().every((x) => x.disabled), 'its end alone');
      assert.equal(w.way().textContent, 'It begins further up');
      let up = 0; d.w.HTMLElement.prototype.scrollIntoView = function () { if (this.hasAttribute('data-request-start')) up += 1; };
      await d.click(w.way());
      assert.equal(up, 1, 'and that leads to the beginning');
      await w.look(true);
      assert.ok(w.allow().every((x) => !x.disabled));
      assert.equal(w.way(), null);
      await d.click(w.allow()[0]); await d.click(w.no());
      assert.deepEqual(w.got, [['a1', 'approve'], ['a1', 'deny']]);
    });
  });
}

test('a folded part: opened, the end is asked for anew', async () => {
  await card(chat({ name: 'write_file', args: JSON.stringify({ content: `one${'\n'.repeat(300)}last` }) }), async (d, w) => {
    await w.look(true);
    assert.ok(w.allow().every((x) => x.disabled));
    await d.click(d.q('[data-approval-show-all]'));
    await w.look(false);
    assert.ok(w.allow().every((x) => x.disabled), 'its end is far below now');
    await w.look(true);
    assert.ok(w.allow().every((x) => !x.disabled));
  });
});

test('every card that asks has the rule: it says which question it is, or is one of the two with the rule in their own file', () => {
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  const own = [], asks = [];
  for (const f of walk(V2).filter((x) => x.endsWith('.tsx') && !x.endsWith('ApprovalCard.tsx'))) {
    for (const m of fs.readFileSync(f, 'utf8').matchAll(/<ApprovalCard\b[^\n]*/g)) (/ asks=\{/.test(m[0]) ? asks : own).push(path.basename(f));
  }
  assert.deepEqual(own.sort(), ['NovieChat.tsx', 'TaskApproval.tsx']);
  assert.deepEqual(asks.sort(), ['AgentHome.tsx', 'Chat.tsx', 'EverythingFeed.tsx', 'NovieKeys.tsx', 'PageSaveCard.tsx', 'ProjectBrowser.tsx', 'RunDetail.tsx']);
  assert.match(fs.readFileSync(path.join(V2, 'components/TaskApproval.tsx'), 'utf8'), /useSeen\([^\n]*, end, false, start\)/);
  assert.match(fs.readFileSync(path.join(V2, 'surfaces/NovieChat.tsx'), 'utf8'), /disabled=\{says !== 'seen' \|\|/);
});
