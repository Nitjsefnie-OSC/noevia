'use strict';
// A press counts only on an answer that has stood still for half a second (Security): on every card that asks and in Code's question. jsdom has no layout: the places
// are said here. The times are the app's own. The same in the built app, with a real layout: qa/v2-real-gate.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const at = (y) => ({ x: 0, y, w: 100, h: 44 });

test('the guard: appearing, moving and coming to life start the clock again; the lasting answer waits twice as long; Decline waits only when it appears', async () => {
  const { AnswerGuard, ARM } = await server.ssrLoadModule('/src/v2/lib/answer-guard.ts');
  const was = ARM.ms; ARM.ms = 500;
  try {
    let now = 0;
    const all = ['decline', 'once', 'always'].map((k) => [k, new AnswerGuard(k, () => now)]);
    const see = (y, on = true) => { for (const [k, g] of all) g.see(at(y), k === 'decline' || on); };
    const counts = () => all.filter(([, g]) => g.counts()).map(([k]) => k);
    assert.deepEqual(counts(), [], 'nothing is there yet');
    see(100); now = 499; see(100); assert.deepEqual(counts(), []);
    now = 500; see(100); assert.deepEqual(counts(), ['decline', 'once']);
    now = 1000; see(100); assert.deepEqual(counts(), ['decline', 'once', 'always']);
    see(140); assert.deepEqual(counts(), ['decline'], 'on a page that keeps moving Decline still works');
    now = 1500; see(140); assert.deepEqual(counts(), ['decline', 'once']);
    see(141); now = 2000; see(141); assert.deepEqual(counts(), ['decline', 'once', 'always'], 'a rounded pixel');
    for (let i = 1; i <= 4; i++) { now += 50; see(141 + i); }
    assert.deepEqual(counts(), ['decline'], 'a slow slide, one pixel at a time');
    now = 5000; see(145, false); see(145); assert.deepEqual(counts(), ['decline'], 'just came to life');
    now = 9000; see(145); for (const [, g] of all) g.reset(); see(145);
    assert.deepEqual(counts(), [], 'another question: also Decline is a new button');
  } finally { ARM.ms = was; }
});

/** One card or question, whose buttons stand where `y` says. */
async function stage(d, element) {
  const { ARM } = await d.ssr('/src/v2/lib/answer-guard.ts');
  ARM.ms = 500; // the app's own time; the harness sets it to nothing for the other tests
  const w = { y: 100, got: [] };
  d.w.HTMLElement.prototype.getBoundingClientRect = function () { const y = this.tagName === 'BUTTON' ? w.y : 0; return { x: 0, y, left: 0, top: y, width: 100, height: 44, right: 100, bottom: y + 44 }; };
  w.draw = async (id) => d.mount(await element(d, id, (x) => w.got.push(x)));
  const b = (re) => d.qa('button').find((x) => re.test(x.textContent));
  const send = (re, type, more = {}) => d.act(async () => { b(re).dispatchEvent(new d.w.MouseEvent(type, { bubbles: true, cancelable: true, ...more })); });
  w.down = (re) => send(re, 'pointerdown');
  w.up = (re) => send(re, 'click', { detail: 1 });
  w.tap = async (re) => { await w.down(re); await w.up(re); };
  w.key = async (re, repeat) => { const e = new d.w.KeyboardEvent('keydown', { key: 'Enter', repeat, bubbles: true, cancelable: true }); await d.act(async () => { b(re).dispatchEvent(e); }); return e.defaultPrevented; };
  await w.draw('q1');
  return w;
}
const E = (d, c, props) => d.React.createElement(c, props);
const PLACES = {
  'a card in Chat': [async (d, id, got) => { const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx'); return E(d, ToolCalls, { calls: [{ name: 'write_file', args: '{"path":"a.md"}', target: 'a.md', status: 'pending', approvalId: id }], onDecide: (q, x) => got([q, x]) }); }, /^Approve$/, /^Deny$/, /^Allow for this chat$/, ['approve', 'deny', 'approve_all']],
  'the question in Code': [async (d, id, got) => { const { Question } = await d.ssr('/src/v2/components/Question.tsx'); const a = (label, x) => ({ label, onAnswer: () => got([id, x]) }); return E(d, Question, { id, title: 'Run?', busy: false, approve: a('Allow once', 'approve'), decline: a('Decline', 'deny'), more: a('Allow for this task', 'approve_all') }); }, /^Allow once$/, /^Decline$/, /^Allow for this task$/, ['approve', 'deny', 'approve_all']],
};
for (const [name, [element, once, no, more, [yes, deny, always]]] of Object.entries(PLACES)) {
  test(`${name}: a tap in flight answers nothing, neither when the buttons appear, nor when they move, nor for the next question in the same place`, async () => {
    await withDom(server, { role: 'admin' }, async (d) => {
      const w = await stage(d, element);
      for (const b of [once, no, more]) await w.tap(b);
      assert.deepEqual(w.got, [], 'just appeared');
      await d.settle(560);
      await w.tap(more); assert.deepEqual(w.got, [], 'the lasting one waits twice as long');
      await w.tap(once); assert.deepEqual(w.got, [['q1', yes]]);
      w.y = 160; await w.tap(once);
      assert.equal(w.got.length, 1, 'moved, and pressed before anybody looked');
      await w.tap(no); assert.deepEqual(w.got.at(-1), ['q1', deny], 'Decline works on a page that moves');
      await d.settle(150); await w.down(once); await d.settle(420); await w.up(once);
      assert.equal(w.got.length, 2, 'a finger that came down too early doesn’t count, however late it is lifted');
      await d.settle(560);
      await w.tap(more); assert.deepEqual(w.got.at(-1), ['q1', always]);
      await w.draw('q2');
      for (const b of [once, no, more]) await w.tap(b);
      assert.equal(w.got.length, 3, 'the next question’s buttons are new ones');
      await d.settle(560);
      await w.tap(no); assert.deepEqual(w.got.at(-1), ['q2', deny]);
    });
  });
  test(`${name}: by keyboard Enter answers where he went, and a held key allows nothing`, async () => {
    await withDom(server, { role: 'admin' }, async (d) => {
      const w = await stage(d, element);
      assert.notEqual(d.w.document.activeElement?.tagName, 'BUTTON', 'the focus is put on no answer');
      await d.settle(560);
      assert.deepEqual([await w.key(once, true), await w.key(more, true), await w.key(no, true), await w.key(once, false)], [true, true, false, false]);
      await d.click(d.qa('button').find((x) => once.test(x.textContent))); // what a browser sends for Enter: a click without a pointer
      assert.deepEqual(w.got, [['q1', yes]]);
      w.y = 160; await d.click(d.qa('button').find((x) => once.test(x.textContent)));
      assert.equal(w.got.length, 1, 'the button moved in the very moment of the key: looked at once more at the press itself');
    });
  });
}
test('half a second in the app', () => {
  assert.match(require('node:fs').readFileSync(require('node:path').join(__dirname, '../../src/v2/lib/answer-guard.ts'), 'utf8'), /ARM = \{ ms: 500 \}/);
});
