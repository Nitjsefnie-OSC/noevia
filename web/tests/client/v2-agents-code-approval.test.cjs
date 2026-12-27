'use strict';
// The question of a code task on the Agents page (surfaces/Agents.tsx): the same card as in chat, by the same rule. An answer that allows is there only for what stands
// whole on the card, and works once its end was in view. And the cards beside it: nothing is allowed while part of its text is folded away. jsdom through Vite SSR; made-up data.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { standInView } = require('./v2-project-world.cjs');
const { APPROVAL, PLAN, PLAN_CARD } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ROW = { id: 't1', projectId: 'p1', projectName: 'Kitchen', title: 'Tidy the notes', status: 'waiting_approval', stage: null, updatedAt: Date.now() - 60000, approvalAction: 'edit_file' };
const ask = (over = {}) => ({ ...APPROVAL, ...over });
const EDIT = { action: 'edit_file', title: 'Edit a.js', command: '', arguments: null, paths: ['a.js'], diff: { path: 'a.js', oldText: 'one\ntwo\n', newText: 'one\n2\n' } };

/** The Tasks page with one waiting code task. `next` is what the task asks after an answer; `status` what the server says to an answer. */
async function page(approval, fn, { inView = true, next = null, status = 200, code, read = 200 } = {}) {
  const w = { approval, sent: [], reads: 0, status, read, next, row: ROW };
  const handler = (rel, method, body) => {
    if (rel === '/api/features') return { flags: { agents: true, codeHarness: true }, features: [] };
    if (rel.startsWith('/api/agents/channels')) return { channels: [] };
    if (rel.startsWith('/api/agents/feed')) return { items: [] };
    if (rel.startsWith('/api/agents/runs')) return { runs: [] };
    if (rel === '/api/agents/settings') return { paused: false, fullAuto: false, dailyTokenCap: 1, usedToday: 0, runTokenCap: 1, maxRunSecs: 1 };
    if (rel === '/api/workspace') return { projects: [], freeChats: [] };
    if (rel.startsWith('/api/code/active')) return { tasks: [w.row], total: 1 };
    if (rel === '/api/projects/p1/code/t1' && method === 'GET') { w.reads += 1; return w.read === 200 ? { id: 't1', status: w.approval ? 'waiting_approval' : 'running', approval: w.approval } : json({ error: 'x' }, w.read); }
    if (rel === '/api/projects/p1/code/t1/approve' && method === 'POST') { w.sent.push([body.decision, body.approvalId]); w.approval = w.next; return w.status === 200 ? { ok: true } : json({ error: 'That approval is not open.', ...(code ? { code } : {}) }, w.status); }
    return undefined;
  };
  await withDom(server, { role: 'admin', hash: '#/agents/tasks', handler }, async (d) => {
    if (!globalThis.DOMRect) globalThis.DOMRect = class { constructor(x = 0, y = 0, width = 0, height = 0) { Object.assign(this, { x, y, width, height, top: y, left: x, right: x + width, bottom: y + height }); } };
    d.w.DOMRect ??= globalThis.DOMRect;
    const { reveal, restore } = standInView(d, inView);
    try {
      (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
      const { AgentsSurface } = await d.ssr('/src/v2/surfaces/Agents.tsx');
      const { ShellContext } = await d.ssr('/src/v2/shell/shell-context.tsx');
      const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
      const { AreasProvider } = await d.ssr('/src/v2/data/areas.tsx');
      const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
      const { DEFAULT_LAYOUT } = await d.ssr('/src/v2/shell/layout-model.ts');
      const { TooltipProvider } = await d.ssr('/src/v2/components/ui/tooltip.tsx');
      const shell = { isMobile: false, isTablet: false, inspectorOpen: false, setInspectorOpen() {}, openHistory() {}, openSettings() {}, layout: DEFAULT_LAYOUT, setLayout() {} };
      const E = d.React.createElement;
      await d.mount(E(ShellContext.Provider, { value: shell }, E(TooltipProvider, null, E(UnfinishedProvider, null, E(AreasProvider, null, E(ActiveTasksProvider, null, E(AgentsSurface)))))));
      await d.waitFor(() => w.reads > 0, { what: 'the question to be read' });
      await d.settle(80);
      const card = () => d.q('[data-approval="open"]');
      const answers = () => [...card().querySelectorAll('button')].filter((b) => /^(Allow|Approve|Accept|Decline|Open in Code)/.test(b.textContent)).map((b) => `${b.textContent}${b.disabled ? ' (off)' : ''}`);
      const press = async (name) => { await d.click([...card().querySelectorAll('button')].find((b) => b.textContent === name)); await d.settle(80); };
      await fn(d, w, { card, answers, press, reveal });
    } finally { restore(); }
  });
}

test('a whole edit can be allowed, once its end was in view: its removed lines, its files and the rest of the call stand on the card', async () => {
  await page(ask({ ...EDIT, arguments: { replace_all: true } }), async (d, w, { card, answers, press, reveal }) => {
    assert.deepEqual([...card().querySelectorAll('[data-action-code] [data-line]')].map((x) => [x.dataset.line, x.querySelector('.code-text').textContent]), [['same', 'one'], ['del', 'two'], ['add', '2'], ['same', 'true']]);
    assert.match(card().textContent, /replace_all/);
    assert.deepEqual(answers(), ['Allow once (off)', 'Decline', 'Allow for this task (off)']);
    await reveal();
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
    await press('Allow for this task');
    assert.deepEqual(w.sent, [['approve_all', 'a1']]);
  }, { inView: false });
});

test('what is not whole on the card can only be declined, with the way to Code', async () => {
  const L = 'x'.repeat(4000);
  for (const [why, a] of Object.entries({
    'the new text may be cut': ask({ ...EDIT, diff: { path: 'a.js', oldText: 'a', newText: L } }),
    'the old text may be cut': ask({ ...EDIT, diff: { path: 'a.js', oldText: L, newText: 'a' } }),
    'a second file': ask({ ...EDIT, paths: ['a.js', 'b.js'] }),
    'an edit without its change': ask({ ...EDIT, diff: null, arguments: { path: 'a.js' } }),
    'a command nobody handed over': ask({ command: '', arguments: null }),
    'a plan that did not come': { ...PLAN_CARD(), plan: null },
    'a plan with neither a goal nor steps': PLAN_CARD({ context: ['CONTEXT'] }),
    'a question that does not say what it does': { id: 'a1', title: 'Write file', command: null, paths: ['src/app.ts'], reason: 'Apply patch', diff: null },
    'a question of another kind of action': ask({ action: 7 }),
  })) {
    await page(a, async (d, w, { answers, press }) => {
      assert.deepEqual(answers(), ['Decline', 'Open in Code'], why);
      await press('Decline');
      assert.deepEqual(w.sent, [['deny', a.id]], why);
    });
  }
});

const one = (path, oldText, newText, over = {}) => ({ path, oldText, newText, oldCut: false, newCut: false, ...over });
test('a second change to the same file stands on the card too, or nothing allows: not listed, or cut; no old text is never called a new file', async () => {
  const [first, second] = [one('a.js', 'one\n', '1\n'), one('a.js', 'two\n', 'SECOND\n')];
  const listed = (changes, changesTotal = 2) => ask({ ...EDIT, diff: { path: 'a.js', oldText: 'one\n', newText: '1\n' }, changes, changesTotal });
  await page(listed([first, second]), async (d, w, { card, answers }) => {
    assert.match(card().textContent, /SECOND/);
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
  });
  for (const [changes, says] of [[[first], /1 more change isn.t listed/], [[first, { ...second, newCut: true }], /Part of this change is missing here/]]) {
    await page(listed(changes), async (d, w, { card, answers }) => { assert.match(card().textContent, says); assert.deepEqual(answers(), ['Decline', 'Open in Code']); });
  }
  await page(listed([one('a.js', null, 'text\n')], 1), async (d, w, { card, answers }) => {
    assert.match(card().querySelector('[data-action-before]').textContent, /What was there before isn.t known/);
    assert.doesNotMatch(card().textContent, /new file/i);
    assert.ok(answers().includes('Allow once'));
  });
});

test('an edit as pi sends it, only in the call: both pieces stand on the card as lines; without its texts it can only be declined', async () => {
  const pi = (args) => ask({ ...EDIT, title: 'edit', diff: null, changes: [], changesTotal: 0, arguments: { path: 'a.js', ...args } });
  await page(pi({ edits: [{ oldText: 'one\n', newText: '1\n' }, { oldText: 'two\n', newText: 'SECOND\n' }] }), async (d, w, { card, answers }) => {
    assert.deepEqual([...card().querySelectorAll('[data-action-change] [data-line]')].map((x) => [x.dataset.line, x.querySelector('.code-text').textContent]), [['del', 'one'], ['add', '1'], ['del', 'two'], ['add', 'SECOND']]);
    assert.doesNotMatch(card().textContent, /oldText|\\n/);
    assert.doesNotMatch(card().textContent, /— edit/, 'the name of its tool is no title');
    assert.deepEqual(answers(), ['Allow once', 'Decline', 'Allow for this task']);
  });
  await page(pi({ content: '' }), async (d, w, { card, answers }) => {
    assert.match(card().textContent, /The file will be empty\. What was there before isn.t known\./);
    assert.match(card().textContent, /which can’t be allowed here yet/); assert.doesNotMatch(card().textContent, /can’t be shown in full/);
    assert.deepEqual(answers(), ['Decline', 'Open in Code'], 'the server takes no yes for it');
  });
  await page(ask({ action: 'network', kind: 'fetch', title: 'fetch', command: '', arguments: null, paths: [] }), async (d, w, { card }) => assert.match(card().textContent, /— fetch/, 'all that is known of it stays'));
  await page(pi({}), async (d, w, { answers }) => assert.deepEqual(answers(), ['Decline', 'Open in Code']));
});

test('the list says that the task has moved: it is read again, and the next question is there; a reading that fails takes away none that waits', async () => {
  await page(null, async (d, w, { card }) => {
    const moved = async (by) => { w.row = { ...ROW, updatedAt: ROW.updatedAt + by }; await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.settle(80); };
    assert.ok(!card(), 'read a moment before the next question came');
    w.approval = ask({ id: 'a2', command: 'npm run next', arguments: null });
    const reads = w.reads;
    await moved(0);
    assert.equal(w.reads, reads, 'nothing moved, nothing is read');
    await moved(1);
    assert.match(card().textContent, /npm run next/);
    w.read = 502;
    await moved(2);
    assert.ok(w.reads > reads + 1);
    assert.match(card().textContent, /npm run next/);
    w.read = 200; w.approval = null;
    await moved(3);
    assert.ok(!card(), 'answered elsewhere');
  });
});

test('the row says in words what the task asks, never "edit_file"', async () => {
  await page(ask(), async (d) => {
    assert.match(d.text(), /Edit files/);
    assert.doesNotMatch(d.text(), /edit_file/);
  });
});

test('a plan whose call is too long to be shown at once says why it cannot be approved, with the details open; shown whole, it can', async () => {
  await page({ ...PLAN_CARD(), arguments: { goal: 'x', long: Array.from({ length: 100 }, (_, i) => `step ${i}`) } }, async (d, w, { card, answers }) => {
    assert.deepEqual(answers(), ['Approve the plan (off)', 'Decline']);
    assert.equal(card().querySelector('[data-approval-folded]').textContent, 'Part of the text is not shown yet. Show all of it first.');
    assert.equal(card().querySelector('[data-approval-show-all]').closest('details').open, true);
    await d.click(card().querySelector('[data-approval-show-all]'));
    assert.deepEqual(answers(), ['Approve the plan', 'Decline']);
    assert.ok(!card().querySelector('[data-approval-folded]'));
  });
  await page(PLAN_CARD(), async (d, w, { card }) => { assert.ok(!card().querySelector('[data-approval-folded]')); assert.equal(card().querySelector('details')?.open ?? false, false); });
});

test('a plan can be approved with all its fields on the card; a finished change is accepted in Code, not here', async () => {
  await page(PLAN_CARD(), async (d, w, { card, answers }) => {
    assert.equal(card().querySelectorAll('[data-plan-field]').length, Object.keys(PLAN).length);
    assert.deepEqual(answers(), ['Approve the plan', 'Decline']);
  });
  await page(ask({ action: 'review_change', title: 'Accept', kind: 'review', command: '', arguments: { branch: 'task/x', baseSha: 'a1', headSha: 'b2' } }), async (d, w, { answers, press }) => {
    assert.deepEqual(answers(), ['Decline', 'Open in Code']);
    await press('Open in Code');
    assert.equal(d.w.location.hash, '#/code/p1/t1');
    assert.deepEqual(w.sent, []);
  });
});

test('a delete or a push is asked every time: no "Allow for this task"', async () => {
  for (const a of [ask({ action: 'delete', command: '', arguments: null, paths: ['a.js'] }), ask({ action: 'git_push', command: 'git push', arguments: null })]) {
    await page(a, async (d, w, { answers }) => assert.deepEqual(answers(), ['Allow once', 'Decline'], a.action));
  }
});

test('an answer goes to the question on screen; then the next one is there, or that nothing waits; what became of an answer that failed is said', async () => {
  await page(ask(), async (d, w, { card, press }) => {
    await press('Allow once');
    assert.deepEqual(w.sent, [['approve', 'a1']]);
    await d.waitFor(() => /rm old/.test(card()?.textContent ?? ''), { what: 'the next question' });
    await press('Decline');
    assert.deepEqual(w.sent[1], ['deny', 'a2']);
  }, { next: ask({ id: 'a2', command: 'rm old', arguments: null }) });
  await page(ask(), async (d, w, { press }) => {
    await press('Allow once');
    assert.ok(!d.q('[data-approval="open"]'), 'the old question does not stay');
    assert.ok(d.qa('[role="alert"]').some((x) => /Your answer did not go through/.test(x.textContent)));
  }, { status: 409 });
  await page(ask(), async (d, w, { card, press }) => {
    await press('Allow once');
    assert.ok(card(), 'it still waits');
    assert.ok(d.qa('[role="alert"]').length > 0);
  }, { status: 500, next: ask() });
  await page(ask(), async (d) => { assert.ok(!d.q('[data-approval="open"]')); assert.ok(d.q('[role="alert"]')); }, { read: 502 });
});

test('an answer that is not taken says why, and a question that still waits stays: never "already answered" for it', async () => {
  for (const [code, re] of [['busy', /Another task of this project is working/], ['not_whole', /doesn’t show all that it would allow/], ['something_new', /did not go through/], [undefined, /did not go through/]]) {
    await page(ask({ asleep: true }), async (d, w, { card, press }) => {
      assert.match(card().querySelector('[data-asleep]').textContent, /Your answer starts it again/);
      await press('Allow once'); assert.ok(card(), code); const said = d.qa('[role="alert"]').map((x) => x.textContent).join(' '); assert.match(said, re); assert.doesNotMatch(said, /already answered|not open|something_new/);
    }, { status: 409, code, next: ask({ asleep: true }) });
  }
});
test('the other cards: while part of the text is folded away nothing is allowed, Deny works; opened, it is allowed', async () => {
  const long = `start${'\n'.repeat(300)}last line`;
  await withDom(server, { handler: () => undefined }, async (d) => {
    const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx');
    const sent = [];
    const show = async (call) => { await d.mount(d.React.createElement(ToolCalls, { calls: [{ status: 'pending', approvalId: 'x', target: '', ...call }], onDecide: (id, what) => sent.push(what) })); await d.settle(50); };
    const on = () => d.qa('[data-approval="open"] button').filter((b) => !b.disabled).map((b) => b.textContent);
    await show({ name: 'write_file', args: JSON.stringify({ path: 'a', content: long, more: long }) });
    assert.deepEqual(on().filter((b) => /Approve|Allow/.test(b)), []);
    assert.ok(on().includes('Deny'));
    await d.click(d.q('[data-approval-show-all]'));
    assert.deepEqual(on().filter((b) => /Approve|Allow/.test(b)), [], 'one of two is not all');
    await d.click(d.q('[data-approval-show-all]'));
    assert.equal(on().filter((b) => /Approve|Allow/.test(b)).length, 2);
  });
  // A page save has lines for its Space, title and text; anything else in the call is shown as it is.
  for (const [args, seen] of [[{ spaceId: 's', title: 'T', content: 'text', replace: 'EVERYTHING' }, true], [{ spaceId: 's', title: 'T', content: 'text' }, false], ['no JSON', true]]) {
    await withDom(server, { role: 'member', handler: () => undefined }, async (d) => {
      const { ToolCalls } = await d.ssr('/src/v2/surfaces/Chat.tsx');
      await d.mount(d.React.createElement(ToolCalls, { calls: [{ name: 'space_page_save', status: 'pending', approvalId: 'x', target: '', once: true, args: typeof args === 'string' ? args : JSON.stringify(args) }], onDecide() {} }));
      await d.waitFor(() => d.q('[data-approval="open"]'), { what: 'the card' });
      assert.equal(!!d.q('[data-approval-call]'), seen, JSON.stringify(args));
      if (seen) assert.match(d.q('[data-approval-call]').textContent, /EVERYTHING|no JSON/);
    });
  }
});
