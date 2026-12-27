'use strict';
// The Code tab's page (who has the tab at all: v2-code-tab.test.cjs; a member's read-only view: v2-member-code-view.test.cjs). Start, follow, answer, stop; every failure is a fixed sentence. jsdom through
// Vite SSR against an in-memory harness (not a real browser, and no real task was run).
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, json } = require('./v2-dom-harness.cjs');
const { openProject, openCode, count } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const FLAGS = { codeHarness: true };
const tick = (d, el) => d.act(async () => { el.dispatchEvent(new d.w.MouseEvent('click', { bubbles: true, cancelable: true })); });

test('a project\'s page has no Code page and no pill for it: with Research and Browser off there are no tabs at all', async () => {
  const none = codeServer();
  await openProject(server, { flags: FLAGS, routes: none.routes }, async (d) => {
    assert.deepEqual(d.tabs(), []);
    assert.equal(d.q('[role="tablist"]'), null);
    assert.ok(d.q('textarea[aria-label="Project instructions"]'));
    assert.equal(d.q('[data-project-code]'), null, 'no tasks, no line');
    assert.equal(d.q('textarea[aria-label="What the task should do"]'), null);
  });
  await openProject(server, { flags: { ...FLAGS, deepResearch: true }, routes: (rel, ...rest) => (rel === '/api/projects/p1/research' ? { budget: {}, available: true, reason: null, jobs: [] } : none.routes(rel, ...rest)) }, async (d) => {
    assert.deepEqual(d.tabs(), ['Overview', 'Research'], 'the others stay');
  });
  await openProject(server, { flags: {}, routes: none.routes }, async (d) => { assert.equal(count(d.requests, /\/code(\/|$)/), 0, 'Code switched off: nothing is asked'); });
});

test('a project with code tasks says so in one quiet line, which opens them in Code; an old one opens from there', async () => {
  const c = codeServer({ tasks: [task({ id: 'x', status: 'completed', task: 'Rename the helper' }), task({ id: 'y', status: 'failed', task: 'Print one recipe' }), task({ id: 'z' })] });
  await openProject(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.equal(d.q('[data-project-code]').textContent, '3 code tasks');
    await d.click(d.q('[data-project-code]'));
    assert.equal(d.w.location.hash, '#/code');
    const { readPref } = await d.ssr('/src/v2/lib/persist.ts');
    assert.equal(readPref('codeOnly', ''), 'p1', 'with only this project in the list');
    assert.equal(readPref('codeProject', ''), 'p1', 'and the next task is listed under it');
  });
});

test('a project whose code the server does not give, or cannot read, says so in one sentence; the second can be asked again', async () => {
  const gone = codeServer();
  await openCode(server, { flags: FLAGS, routes: (rel, method, body) => (/\/code$/.test(rel) ? json({ error: 'project not found' }, 404) : gone.routes(rel, method, body)) }, async (d) => {
    assert.match(d.text(), /Code isn't available for this project\./);
    assert.equal(d.q('[data-code-box]'), null);
  });
  const c = codeServer({ fail: { read: true } });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.match(d.text(), /Could not load the tasks\./);
    c.fail.read = false;
    await d.click(d.button('Try again'));
    await d.settle(100);
    assert.ok(d.q('[data-code-box]'));
  });
});

const SITES = 'input[aria-label="Sites it may reach"]';
const WHAT = 'textarea[aria-label="What the task should do"]';
const may = (d) => d.q('[data-code-may]').textContent;
const network = (d) => d.lines('[data-may]').find(([n]) => n === 'Reach the network')[1];
const wayOut = async (d, sites) => { await d.open('may'); await d.press('Reach the network'); if (sites) await d.setValue(d.q(SITES), sites); };

test('a new task: one question, the folder under it, the box with what it may do and Send; nothing else', async () => {
  await openCode(server, { flags: FLAGS, hash: '#/code/new', routes: codeServer().routes }, async (d) => {
    assert.equal(d.q('.code-column').textContent, 'What should we work on?api');
    assert.equal(d.qa('h1').length, 1);
    assert.equal(d.q(WHAT).placeholder, 'Describe the task');
    assert.deepEqual(d.qa('[data-code-box] :is(select, button)').map((x) => x.getAttribute('aria-label') || x.textContent), ['Asks before changes', 'Start task']);
    assert.equal(d.button('Start task').disabled, true);
    assert.equal(count(d.requests, /\/code$/, 'GET'), 1, 'one read');
    assert.doesNotMatch(d.text(), /Options/);
  });
});

test('of several folders none is taken for him: it says so, Send asks for one and starts nothing; one folder needs no choice', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes, folder: '' }, async (d) => {
    assert.match(d.q('[data-code-folder-choice]').textContent, /Choose a folder/);
    assert.equal(d.button('Start task').disabled, true, 'nothing is written yet');
    await d.setValue(d.q(WHAT), 'Do it');
    await d.click(d.button('Start task')); await d.settle(60);
    assert.deepEqual(c.starts, []);
    assert.deepEqual(d.lines(), [['api'], ['web']], 'the folders under their real names, and nothing else');
    await d.press('web');
    assert.match(d.q('[data-code-folder-choice]').textContent, /web/);
    await d.click(d.button('Start task')); await d.settle(100);
    assert.deepEqual(c.starts.map((s) => s.repository), ['web']);
    assert.equal(d.q('[data-code-folder]').textContent, 'Works in web', 'the task says where it works');
  });
  const one = codeServer({ repositories: [{ id: 'only-one' }] });
  await openCode(server, { flags: FLAGS, routes: one.routes, folder: '' }, async (d) => {
    assert.match(d.q('[data-code-folder-choice]').textContent, /only-one/, 'he is told which one it is');
    await d.setValue(d.q(WHAT), 'Do it'); await d.click(d.button('Start task')); await d.settle(100);
    assert.equal(one.starts[0].repository, 'only-one');
  });
});

test('the folder used last is there for the next task, so it is only write and Send; one the server no longer has is not taken', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes, folder: '' }, async (d) => {
    await d.open('folder'); await d.press('web');
    await d.setValue(d.q(WHAT), 'One'); await d.click(d.button('Start task')); await d.settle(100);
    c.tasks = [{ ...c.tasks[0], status: 'completed' }]; await d.goTo('#/code/new');
    assert.match(d.q('[data-code-folder-choice]').textContent, /web/);
    await d.setValue(d.q(WHAT), 'Two'); await d.click(d.button('Start task')); await d.settle(100);
    assert.deepEqual(c.starts.map((s) => [s.prompt, s.repository]), [['One', 'web'], ['Two', 'web']]);
  });
  await openCode(server, { flags: FLAGS, routes: codeServer().routes, folder: 'gone' }, async (d) => assert.match(d.q('[data-code-folder-choice]').textContent, /Choose a folder/));
});

/** The page of a running task whose talk has sizes: `more` brings text, `grown` tells the page that something changed its size without any. */
async function sized(fn) {
  const c = codeServer({ tasks: [task({ status: 'running' })] });
  const watching = []; const before = globalThis.ResizeObserver;
  await openCode(server, { flags: FLAGS, routes: c.routes, seed: () => { globalThis.ResizeObserver = class { constructor(cb) { this.cb = cb; } observe(el) { watching.push([el, this.cb]); } unobserve() {} disconnect() {} }; }, task: 't1' }, async (d) => {
    try {
      const el = d.q('.code-scroll'); const s = { height: 1000, top: 0, room: 400 };
      Object.defineProperties(el, { scrollHeight: { get: () => s.height }, clientHeight: { get: () => 400 }, scrollTop: { get: () => s.top, set: (v) => { s.top = Math.min(v, s.height - 400); } } });
      const event = (name, at = el) => d.act(async () => { at.dispatchEvent(new d.w.Event(name, { bubbles: true })); });
      const grown = () => d.act(async () => { for (const [x, cb] of watching) if (x === el || x === el.firstElementChild) cb([{ target: x, contentRect: { width: 300 } }]); });
      const more = async (words) => { if (!words) s.height += 500; const text = words ?? `More ${s.height}`; c.tasks = [{ ...c.tasks[0], updatedAt: c.tasks[0].updatedAt + 1, assistantOutput: { text, truncated: false } }]; await d.waitFor(() => d.text().includes(text), { what: 'more' }); await d.settle(40); };
      await more(); await event('scroll');
      await fn(d, { el, s, end: () => s.height - 400, event, grown, more });
    } finally { globalThis.ResizeObserver = before; }
  });
}

test('a task stays at its end while more comes or what is there grows, also when the page hears late of its own way there', async () => {
  await sized(async (d, { s, end, event, grown, more }) => {
    assert.equal(s.top, end());
    s.height += 300; await event('scroll');
    await more(); assert.equal(s.top, end(), 'more had come below before it heard');
    s.height += 700; await grown(); assert.equal(s.top, end(), 'a font, the Markdown');
    s.height -= 200; s.top = end(); await event('scroll'); await more(); assert.equal(s.top, end(), 'shorter for a moment');
  });
});

// Recorded in a browser (320 px, German): a font finishes loading and the talk gets a line shorter, 634 to 609. The browser moves the page from 340 to 315, the end of it now. Six
// milliseconds later the changed lines are drawn, before the page heard of that. It took the 315 for his own scrolling and stood there, with its end at 863.
test('a font makes the talk shorter, the browser moves the page back, and the changed lines come before anybody heard of it: it goes on to its end; his own way up in that moment counts', async () => {
  for (const heard of [false, true]) for (const up of [0, 90]) await sized(async (d, { el, s, end, event, grown, more }) => {
    const at = `${heard ? 'the scroll event too' : 'only the lines'}, ${up} px up`; await more(); await event('scroll'); assert.equal(s.top, end(), at);
    // The lines are as high as they are from the moment they are drawn, not before.
    const { height } = s; const short = height - 24; let drawn = false; const lines = () => d.text().includes('The lines are there');
    Object.defineProperty(s, 'height', { configurable: true, get: () => short + (lines() ? 548 : 0) });
    s.top = short - s.room - up; const then = s.top;
    const seen = new d.w.MutationObserver(() => { if (!drawn && lines()) { drawn = true; if (heard) el.dispatchEvent(new d.w.Event('scroll', { bubbles: true })); } }); seen.observe(el, { childList: true, subtree: true, characterData: true });
    await more('The lines are there'); seen.disconnect(); await event('scroll'); await grown();
    assert.equal(s.top, up ? then : short + 548 - s.room, at);
  });
});

test('whoever reads further up is never pulled down, whatever moved the page: nobody touched it (a screen reader, the page search, Tab), also before the page heard of it; a mark, the focus or something he opens hold it too', async () => {
  for (const heard of [true, false]) await sized(async (d, { s, end, event, grown, more }) => {
    s.top = end() - 90; if (heard) await event('scroll');
    const at = s.top; await more(); await grown(); await event('scroll'); await more();
    assert.equal(s.top, at, `heard of it first: ${heard}`);
    s.top = end(); await event('scroll'); await more(); assert.equal(s.top, end(), 'back at the end, it follows again');
  });
  await sized(async (d, { el, s, end, grown, more }) => {
    const at = s.top; const inside = el.firstElementChild;
    d.w.getSelection().selectAllChildren(inside.firstElementChild); await more(); await grown(); assert.equal(s.top, at, 'marked');
    d.w.getSelection().removeAllRanges(); await more(); assert.equal(s.top, end());
    const link = d.w.document.createElement('button'); inside.append(link); const then = s.top;
    link.focus(); await more(); await grown(); assert.equal(s.top, then, 'the focus stands there'); link.remove();
  });
  await sized(async (d, { el, s, event, grown, more }) => {
    const at = s.top; await event('pointerdown', el.firstElementChild); s.height += 700; await grown(); await more(); assert.equal(s.top, at, 'he opened something');
  });
});

test('after his answer the page follows again, also from a little above the end; unless he goes up once more', async () => {
  const asks = task({ status: 'waiting_approval', approval: { id: 'a1', action: 'execute_command', title: 'npm test', kind: 'execute', command: 'npm test', paths: [], reason: '', arguments: null, diff: null } });
  for (const up of [false, true]) {
    const c = codeServer({ tasks: [asks] });
    await openCode(server, { flags: FLAGS, routes: c.routes, task: 't1' }, async (d) => {
      const el = d.q('.code-scroll'); const s = { height: 1000, top: 540 };
      Object.defineProperties(el, { scrollHeight: { get: () => s.height }, clientHeight: { get: () => 400 }, scrollTop: { get: () => s.top, set: (v) => { s.top = Math.min(v, s.height - 400); } } });
      const scroll = () => d.act(async () => { el.dispatchEvent(new d.w.Event('scroll')); });
      await scroll();
      await d.click(d.button('Allow once'));
      if (up) { s.top = 100; await scroll(); }
      s.height = 1500; c.tasks = [{ ...asks, status: 'running', approval: null, updatedAt: asks.updatedAt + 9, assistantOutput: { text: 'It goes on', truncated: false } }];
      await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.waitFor(() => d.text().includes('It goes on'), { what: 'more' }); await d.settle(40);
      assert.equal(s.top, up ? 100 : 1100, up ? 'he went up' : 'it follows');
    });
  }
});

test('a choice made and the next word pressed at once: the first gives the focus back late, and the second stays open', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes, folder: '' }, async (d) => {
    for (const [first, second] of [['folder', 'may'], ['may', 'folder']]) {
      await d.open(first);
      if (first === 'folder') await d.click(d.q('[data-folder="web"]')); else await d.shut(first);
      await d.click(d.q(second === 'may' ? '[data-code-may]' : '[data-code-folder-choice]')); await d.settle(400);
      assert.ok(d.q(second === 'may' ? '[data-choice-sheet] [data-may]' : '[data-choice-sheet] [data-folder]'), `${second} after ${first}`);
      await d.shut(second); await d.settle(100);
    }
    await d.open('may'); await d.shut('may'); await d.settle(100);
    assert.equal(d.w.document.activeElement, d.q('[data-code-may]'), 'with nothing pressed since, the focus is back on its word');
  });
});

test('no text written before the update is lost: the draft of the project used last comes by itself, the others are offered while the box is empty, each once; a newer draft is never overwritten', async () => {
  const at = Date.now();
  const open = (drafts, last, fn, c = codeServer()) => openCode(server, { flags: FLAGS, routes: c.routes, hash: '#/code/new', seed: (d) => {
    d.w.localStorage.setItem('noevia:chat-drafts-owner', 'u1');
    d.w.localStorage.setItem('noevia:chat-drafts', JSON.stringify(Object.fromEntries(Object.entries(drafts).map(([k, text], i) => [k, { text, updatedAt: at + i }]))));
    if (last) d.w.localStorage.setItem('noevia.v2.codeProject', JSON.stringify(last));
  } }, (d) => fn(d, c, () => JSON.parse(d.w.localStorage.getItem('noevia:chat-drafts'))));
  const OLD = { 'code-p1': 'Water the beans', 'code-p2': 'Fix the bike', 'code-p3': ' ', 'a-chat': 'Hello' };
  const { resetDraftClaim } = await server.ssrLoadModule('/src/v2/data/chat-draft.ts');
  resetDraftClaim();
  await open(OLD, 'p1', async (d, c, held) => {
    assert.equal(d.q(WHAT).value, 'Water the beans', 'of the project used last, though another is newer');
    assert.deepEqual(Object.keys(OLD).map((k) => held()[k].text), Object.values(OLD), 'the old ones stay stored');
    await d.click(d.button('Start task')); await d.settle(100);
    c.tasks = [{ ...c.tasks[0], status: 'completed' }]; await d.goTo('#/code/new');
    assert.deepEqual([c.starts.length, d.q(WHAT).value], [1, ''], 'sent, and it does not come back');
    const older = () => d.q('[data-older-draft]');
    assert.equal(older().textContent, 'An older draft: Fix the bike', 'the other one is offered');
    await d.setValue(d.q(WHAT), 'x'); assert.ok(!older(), 'not over his own text');
    await d.setValue(d.q(WHAT), ''); await d.click(older()); await d.settle(40);
    assert.equal(d.q(WHAT).value, 'Fix the bike');
    await d.setValue(d.q(WHAT), ''); await d.settle(40);
    assert.ok(!older(), 'each once, and no chat\'s nor an empty one');
    assert.equal(held()['code-p2'].text, 'Fix the bike', 'still stored');
  });
  await open(OLD, 'p3', async (d) => assert.equal(d.q(WHAT).value, 'Fix the bike', 'nothing there: the newest other one, never a chat\'s'));
  await open({ ...OLD, 'code-new': 'Mine' }, 'p1', async (d, _c, held) => {
    assert.equal(d.q(WHAT).value, 'Mine');
    assert.deepEqual([held()['code-new'].text, held()['code-p1'].text], ['Mine', 'Water the beans']);
  });
  await open({ 'a-chat': 'Hello' }, '', async (d) => assert.equal(d.q(WHAT).value, ''));
});

test('a task whose folder nobody told this device says nothing of it; a server that says it is believed', async () => {
  await openCode(server, { flags: FLAGS, task: 'q1', routes: codeServer({ tasks: [task({ id: 'q1' })] }).routes }, async (d) => assert.ok(!d.q('[data-code-folder]')));
  await openCode(server, { flags: FLAGS, task: 'q2', routes: codeServer({ tasks: [task({ id: 'q2', folder: { id: 'f1', name: 'Garden plan' } })] }).routes }, async (d) => assert.equal(d.q('[data-code-folder]').textContent, 'Works in Garden plan'));
});

test('what it may do: one line each with how it is now, the server\'s defaults and nothing more; its button says it in a few words', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    await d.open('may');
    assert.deepEqual(d.lines('[data-may]'), [['Read the files', 'yes'], ['Edit files', 'asks you first'], ['Run commands', 'never'], ['Reach the network', 'never'], ['Install dependencies', 'never'], ['Delete files', 'never'], ['Send changes to git', 'never']]);
    await d.press('Run commands');
    assert.equal(d.q('[data-may="execute_command"]').getAttribute('aria-checked'), 'true');
    assert.equal(may(d), 'Asks before changes');
    await d.press('Run commands'); await d.press('Edit files');
    assert.equal(may(d), 'Only reads');
    await d.press('Read the files');
    assert.equal(may(d), 'Asks before changes', 'with nothing allowed the server asks each time, it refuses nothing');
    assert.deepEqual([...new Set(d.lines('[data-may]').map(([, how]) => how))], ['asks you first']);
    assert.ok(!d.q('[data-code-assistant]'), 'one assistant is no choice');
  });
  await openCode(server, { flags: FLAGS, routes: codeServer({ promptPreparation: [{ id: 'direct', label: 'x', available: true, reason: '' }] }).routes }, async (d) => {
    await d.open('may');
    assert.ok(!d.q('[data-prepares]'), 'one way to prepare is no choice');
  });
});

test('the network line says what is true: nothing until a site is named, then those sites without asking; the button says that it is on', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    await wayOut(d, '');
    assert.equal(network(d), 'nothing until you name a site');
    assert.equal(may(d), 'Asks before changes · network');
    for (const [sites, said] of [['pypi.org', 'pypi.org'], ['pypi.org, npmjs.org crates.io', '3 sites']]) {
      await d.setValue(d.q(SITES), sites);
      assert.equal(network(d), 'only the sites you name, without asking');
      assert.equal(may(d), `Asks before changes · network: ${said}`);
    }
  });
});

test('an installation with a named site reaches it without asking: the network line says so though the network is off', async () => {
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => {
    await d.open('may'); await d.press('Install dependencies');
    assert.equal(network(d), 'never');
    await d.setValue(d.q(SITES), 'pypi.org');
    assert.equal(network(d), 'only the sites you name, without asking');
    assert.equal(d.q('[data-may="network"]').getAttribute('aria-checked'), 'false');
  });
});

test('a finished change that waits for him holds nothing: the next task starts; a question in the middle, a planned task and one at work hold it, unless the server says otherwise', async () => {
  const review = { id: 'r1', action: 'review_change', title: 'Accept', kind: 'review', command: '', paths: [], reason: '', arguments: { branch: 'task/x', baseSha: 'a1', headSha: 'b2' }, diff: null, review: { status: 'failed', reviewer: 'planner', reason: 'No answer.' } };
  const asks = { id: 'a1', action: 'execute_command', title: 'npm test', kind: 'execute', command: 'npm test', paths: [], reason: '', arguments: null, diff: null };
  const waits = (approval, over = {}) => task({ id: 'w1', status: 'waiting_approval', approval, ...over });
  for (const [why, tasks, free] of [
    ['a finished change', [waits(review)], true],
    ['two of them', [waits(review), waits(review, { id: 'w2' })], true],
    ['a question in the middle, no word from the server', [waits(asks)], false],
    ['the same, its program is stopped', [waits(asks, { holds: false })], true],
    ['a finished change the server still holds', [waits(review, { holds: true })], false],
    ['a planned task: its card', [waits({ ...review, audit: { overall: 'complete', checks: [], writeUp: null } })], false],
    ['one at work', [task({ id: 'x' })], false],
    ['one at work that is said to hold nothing: only a question can', [task({ id: 'x', holds: false })], false],
    ['a finished change, and one at work behind it', [waits(review), task({ id: 'x' })], false],
  ]) {
    const c = codeServer({ tasks });
    await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
      await d.setValue(d.q(WHAT), 'The next one');
      assert.equal(d.button('Start task').disabled, !free, why);
      const note = d.q('.code-box-busy').textContent;
      assert.match(note, tasks.some((x) => x.status === 'running') ? /^A task is working\. Open it/ : /^A task waits for your answer\. Open it/, why);
      if (!free) return;
      await d.click(d.button('Start task')); await d.settle(100);
      assert.deepEqual(c.starts.map((s) => s.prompt), ['The next one'], why);
    });
  }
});

test('while a task is at work the next one can be set up, not started', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.setValue(d.q(WHAT), 'The next one');
    await d.open('may'); await d.press('Run commands');
    assert.equal(d.q('[data-may="execute_command"]').getAttribute('aria-checked'), 'true');
    assert.equal(d.button('Start task').disabled, true);
    assert.match(d.q('.code-box-busy').textContent, /A task is working\. Open it/);
  });
});

test('the network and its sites are for one task: the next starts without them, and an older stored choice of them is not taken', async () => {
  const c = codeServer();
  let key; let stored;
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await wayOut(d, 'pypi.org'); await d.press('Run commands'); await d.shut('may');
    await d.setValue(d.q(WHAT), 'One'); await d.click(d.button('Start task')); await d.settle(100);
    [[key, stored]] = Object.entries({ ...d.w.localStorage }).filter(([k]) => k.includes('codeChoices'));
    assert.doesNotMatch(stored, /network|pypi/, 'not kept on the device');
    c.tasks = [{ ...c.tasks[0], status: 'completed' }]; await d.goTo('#/code/new');
    assert.equal(may(d), 'Asks before changes');
    await d.setValue(d.q(WHAT), 'Two'); await d.click(d.button('Start task')); await d.settle(100);
  });
  assert.deepEqual(c.starts.map((s) => [s.capabilities, s.domains]), [[['read_repository', 'edit_file', 'network', 'execute_command'], ['pypi.org']], [['read_repository', 'edit_file', 'execute_command'], []]]);
  const old = codeServer();
  const seed = (d) => d.w.localStorage.setItem(key, JSON.stringify({ repository: 'api', capabilities: ['read_repository', 'network', 'delete'], domains: 'evil.example' }));
  await openCode(server, { flags: FLAGS, routes: old.routes, seed }, async (d) => {
    assert.equal(may(d), 'Asks before changes');
    await d.setValue(d.q(WHAT), 'Three'); await d.click(d.button('Start task')); await d.settle(100);
    assert.deepEqual([old.starts[0].capabilities, old.starts[0].domains], [['read_repository', 'delete'], []], 'the others are remembered');
  });
});

test('the last choices are remembered on this device, per project and account; what the server no longer offers does not come back', async () => {
  const c = codeServer();
  const at = (over, fn) => openCode(server, { flags: FLAGS, routes: c.routes, ...over }, fn);
  let stored;
  await at({}, async (d) => {
    await d.open('folder'); await d.press('web');
    await d.open('may'); await d.press('Delete files'); await d.press('Edit files');
    stored = Object.fromEntries(Object.entries({ ...d.w.localStorage }).filter(([k]) => /codeChoices|codeFolder/.test(k)));
    assert.deepEqual(Object.keys(stored).map((k) => k.replace('noevia.v2.', '')).sort(), ['codeChoices.u1.p1', 'codeFolder.u1'], 'what it may do per project, the folder for all');
  });
  const seed = (d) => { for (const [k, v] of Object.entries(stored)) d.w.localStorage.setItem(k, v); };
  await at({ seed }, async (d) => {
    assert.match(d.q('[data-code-folder-choice]').textContent, /web/);
    await d.open('may');
    assert.deepEqual(d.lines('[data-may][aria-checked="true"]').map(([n]) => n), ['Read the files', 'Delete files']);
  });
  c.capabilities = ['read_repository', 'edit_file']; c.repositories = [{ id: 'api' }];
  await at({ seed }, async (d) => {
    assert.equal(may(d), 'Only reads');
    await d.setValue(d.q(WHAT), 'Do it'); await d.click(d.button('Start task')); await d.settle(100);
    assert.deepEqual([c.starts[0].capabilities, c.starts[0].repository], [['read_repository'], 'api']);
  });
});

test('start: the repository, request, allowed things, harness and site list are sent; the task shows, the form is held while it runs, and polling stops when it ends', async () => {
  const c = codeServer();
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.open('folder'); await d.press('web');
    await d.open('may'); await d.press('Run commands'); await d.press('Reach the network');
    await d.setValue(d.q(SITES), 'registry.npmjs.org  pypi.org'); await d.shut('may');
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Fix the failing test');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual(c.starts, [{ repository: 'web', prompt: 'Fix the failing test', capabilities: ['read_repository', 'edit_file', 'execute_command', 'network'], harness: 'pi', promptPreparation: 'direct', domains: ['registry.npmjs.org', 'pypi.org'] }]);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Fix the failing test/);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Working/);
    assert.equal(d.w.location.hash, '#/code/p1/t1', 'the task opens as a conversation');
    assert.equal(d.button('Start task').disabled, true, 'one task at a time');
    assert.match(d.text(), /A task is working\. One task runs per project at a time\./);
    assert.ok(d.button('Stop this task…'));
    const reads = count(d.requests, /\/code$/, 'GET');
    await d.settle(200);
    assert.ok(count(d.requests, /\/code$/, 'GET') > reads, 'reads again while it runs');
    c.tasks = [task({ status: 'completed', result: { tools: 3, allowed: 2, refused: 1, denied: 0 }, meta: { harness: 'pi', harnessVersion: null, protocolVersion: 1, usage: { input: 1, output: 2, total: 1234 }, context: { used: 1, size: 8000, percent: 12 }, commands: 2, failedCommands: 1, messageChunks: 1, limitations: ['No cost reported'] } })];
    await d.settle(200);
    assert.match(d.text(), /Finished after 3 tool calls/);
    assert.match(d.text(), /3 tool calls · 2 allowed · 1 declined by you · 0 refused by Noevia/);
    assert.match(d.text(), /1,234 tokens · context 12% of 8,000 · 2 commands, 1 failed/);
    assert.match(d.text(), /What this assistant did not report \(1\)/);
    const idle = count(d.requests, /\/code$/, 'GET');
    await d.settle(250);
    assert.equal(count(d.requests, /\/code$/, 'GET'), idle, 'no polling once nothing runs');
  });
});

test('the planner preparation can stop for a plan first: approvePlan is sent only when it is chosen and on', async () => {
  const c = codeServer();
  const start = async (d) => { await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it'); await d.click(d.button('Start task')); await d.settle(100); };
  const READ = 'Let me read the plan before it runs';
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.open('may');
    assert.ok(!d.q('[data-read-plan]'), 'only with the planner');
    await d.press('Plan it first');
    assert.deepEqual(d.lines('[data-read-plan]'), [[READ, 'yes']]);
    await d.shut('may');
    await start(d);
    assert.deepEqual([c.starts[0].promptPreparation, c.starts[0].approvePlan], ['planner', true]);
  });
  c.tasks = [];
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.open('may'); await d.press('Plan it first'); await d.press(READ); await d.shut('may');
    await start(d);
    assert.equal('approvePlan' in c.starts[1], false);
  });
});

test('no network proxy, or one that does not answer: network and installs cannot be chosen, say why in their own line, and are never sent', async () => {
  for (const [networkState, words] of [['unconfigured', 'not on this server'], ['unavailable', 'not right now']]) {
    const c = codeServer({ network: false, networkState, defaultCapabilities: ['read_repository', 'edit_file', 'network'] });
    await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
      assert.equal(may(d), 'Asks before changes');
      await d.open('may');
      assert.ok(!d.q(SITES), 'no line for sites');
      for (const a of ['network', 'install_dependency']) { const b = d.q(`[data-may="${a}"]`); assert.deepEqual([b.disabled, b.querySelectorAll('span')[1].textContent], [true, words]); }
      await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
      await d.click(d.button('Start task'));
      await d.settle(100);
      assert.deepEqual(c.starts[0].capabilities, ['read_repository', 'edit_file']);
    });
  }
});

test('what is wrong stands over the box, one sentence each: no repository, no sandbox; with everything in order nothing does', async () => {
  const notes = (d) => d.qa('.code-box-note').map((x) => x.textContent);
  await openCode(server, { flags: FLAGS, routes: codeServer({ repositories: [] }).routes }, async (d) => {
    assert.deepEqual(notes(d), ['No folder is set up for Code on this server yet; an administrator adds one.']);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').disabled, true);
    assert.equal(d.button('Start task').disabled, true);
  });
  await openCode(server, { flags: FLAGS, routes: codeServer({ sandboxed: false }).routes }, async (d) => { assert.deepEqual(notes(d), ['This server runs the coding assistant beside Noevia itself, not in a sandbox.']); });
  await openCode(server, { flags: FLAGS, routes: codeServer().routes }, async (d) => { assert.deepEqual(notes(d), []); });
});

test('a failed start is a fixed sentence, never a route or a status line; 403 and 409 have their own', async () => {
  const c = codeServer({ fail: { start: { status: 500 } } });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    const said = d.q('[role="alert"]').textContent;
    assert.match(said, /The task did not start\. Nothing was changed\. Try again\./);
    assert.doesNotMatch(said, /\/api\/|HTTP|Stub/);
    c.fail.start = { status: 403, error: 'x' };
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.match(d.text(), /Only an administrator can start a code task/);
    c.fail.start = { status: 409, error: 'x' };
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.match(d.text(), /already running for this project, or the coding harness is off/);
  });
});

test('a permission question has the three answers, the command stands whole above it, and an answer sends the id of the one shown; a failed answer keeps it', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })], fail: { decide: 500 } });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], ['Run this command?', ['Decline', 'Allow for this task', 'Allow once']]);
    assert.equal(d.q('[role="group"][aria-label="Command"] .code-text').textContent, 'npm test');
    assert.match(d.text(), /Run the tests/, 'the server\'s own title');
    assert.match(d.text(), /To check the change/);
    assert.equal(d.q('[role="group"][aria-label="cwd"] .code-text').textContent, '/repo', 'what else the call carries');
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.match(d.q('[role="alert"]').textContent, /Your answer did not go through\. Try again\./);
    assert.ok(d.question(), 'the question is still there');
    c.fail.decide = 0;
    await d.click(d.button('Allow once'));
    await d.settle(200);
    assert.deepEqual(c.decisions.map((x) => x.approvalId), ['a1', 'a1']);
    assert.equal(d.question(), null);
    assert.match(d.text(), /Finished/);
  });
});

const REFUSED = [[409, 'busy', /Another task of this project is working\. Your question still waits/], [409, 'work_missing', /can’t be taken up again.*you can stop the task/], [409, 'not_whole', /doesn’t show all that it would allow/], [503, undefined, /can’t take your answer right now\. The question still waits/], [409, 'answered', /already answered/], [409, 'ended', /The task has ended/], [409, undefined, /Your answer did not go through/], [409, 'something_new', /Your answer did not go through\. Try again\./]];
test('an answer the server does not take: each reason in words, the question stays while it waits, and no code or server words are shown', async () => {
  for (const [status, code, re] of REFUSED) {
    const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })], fail: { decide: { status, code } } });
    await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
      await d.click(d.button('Allow once')); await d.settle(200);
      const said = d.q('.code-problem').textContent; assert.match(said, re, String(code)); assert.doesNotMatch(d.text(), /Made-up|work_missing|not_whole|something_new/);
      assert.ok(d.question(), 'it still waits, for the server still has it');
    });
  }
});
test('a question whose assistant has stopped says that the answer starts it again, and only that one', async () => {
  for (const asleep of [true, undefined]) {
    const c = codeServer({ tasks: [task({ status: 'waiting_approval', holds: !asleep, approval: { ...APPROVAL, asleep } })] });
    await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => assert.equal(d.q('[data-asleep]')?.textContent, asleep && 'The assistant has stopped until you answer. Your answer starts it again.'));
  }
});

test('a delete or a push is asked every time: no "Allow for this task", in the answers or in what they do', async () => {
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'delete', title: 'Remove notes.md', command: '', arguments: null, paths: ['notes.md'] } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.deepEqual([d.question().title, d.question().answers], ['Delete notes.md?', ['Decline', 'Allow once']]);
    assert.match(d.question().detail, /asked every time/);
    assert.deepEqual([...d.q('details[data-approval-scope]').querySelectorAll('dt')].map((x) => x.textContent), ['Allow once', 'Decline']);
    assert.deepEqual(d.qa('[data-approval-files] li').map((li) => li.textContent), ['notes.md']);
  });
});

test('every file it touches is listed, not the first five; "What each answer does" states each answer and the no-answer rule', async () => {
  const paths = ['src/a.ts', 'src/b.ts', 'src/c.ts', 'src/d.ts', 'src/e.ts', 'src/f.ts', 'src/g.ts'];
  const c = codeServer({ tasks: [task({ status: 'waiting_approval', approval: { ...APPROVAL, action: 'edit_file', title: 'Tidy the helpers', command: '', paths } })] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    assert.equal(d.question().title, 'Change 7 files?');
    assert.deepEqual(d.qa('[data-approval-files] li').map((li) => li.textContent), paths);
    const scope = d.q('details[data-approval-scope]');
    assert.ok(scope && !scope.open, 'folded until he asks');
    assert.equal(scope.querySelector('summary').textContent, 'What each answer does');
    assert.match(scope.textContent, /Later actions of the same kind in this task run without asking, until the task ends\./);
    assert.match(scope.textContent, /As long as nobody answers, the action is not run\./);
    assert.doesNotMatch(d.text(), /expire|until \d/i, 'no expiry is invented');
  });
});

test('when a task was updated is a whole phrase, "59 min ago", in his language too; the first minute has its own words', async () => {
  const at = async (ms, says) => openCode(server, { flags: FLAGS, task: 't1', routes: codeServer({ tasks: [task({ status: 'completed', updatedAt: Date.now() - ms })] }).routes }, async (d) => assert.match(d.q('[data-code-details]').textContent, says, String(ms)));
  await at(5000, /updated just now/);
  await at(59 * 60000, /updated 59 min ago/);
  await at(3 * 3600000, /updated 3 hrs? ago/);
  const { formatAgo } = await server.ssrLoadModule('/src/v2/i18n/format.ts');
  const now = Date.UTC(2026, 11, 24, 20);
  assert.equal(formatAgo(now - 59 * 60000, now, 'de-DE').replace(/\s/g, ' '), 'vor 59 Min.');
  assert.equal(formatAgo(now - 3 * 86400000, now, 'fr-FR').replace(/\s/g, ' '), 'il y a 3 j');
  assert.doesNotMatch(formatAgo(now - 30 * 86400000, now, 'en-GB'), /ago/, 'after a week the day itself');
});

test('stopping a task that asks says what happens to its question, not that work is cut off', async () => {
  const asks = task({ status: 'waiting_approval', approval: { id: 'a1', action: 'execute_command', title: 'npm test', kind: 'execute', command: 'npm test', paths: [], reason: '', arguments: null, diff: null } });
  const c = codeServer({ tasks: [asks] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    await d.click(d.button('Stop this task…'));
    assert.match(d.q('[role="alertdialog"]').textContent, /The task ends, and its question is declined\. What it already did stays on its own copy\./);
    assert.doesNotMatch(d.q('[role="alertdialog"]').textContent, /The assistant stops now|running/);
    await d.click(d.dialogButton('Keep it waiting')); await d.settle(60);
    assert.equal(c.cancels, 0);
  });
});

test('stopping a task is confirmed first, with what stays and what is lost; Keep it running sends nothing', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    await d.click(d.button('Stop this task…'));
    await d.settle(60);
    const dialog = d.q('[role="alertdialog"]');
    assert.match(dialog.textContent, /stays in the repository/);
    assert.match(dialog.textContent, /refused/);
    await d.click(d.dialogButton('Keep it running'));
    await d.settle(40);
    assert.equal(c.cancels, 0);
    await d.click(d.button('Stop this task…'));
    await d.settle(60);
    await d.click(d.dialogButton('Stop task'));
    await d.settle(150);
    assert.equal(c.cancels, 1);
    assert.match(d.q('[data-task-id="t1"]').textContent, /Stopped by you/);
    assert.equal(d.button('Stop this task…'), undefined);
  });
});

test('outcome words: blocked, not accepted, interrupted and an unreadable record each say what happened without the server\'s words', async () => {
  const c = codeServer({ tasks: [
    task({ id: 'b', status: 'failed', lifecycle: 'blocked', stages: [{ from: null, to: 'planned', revision: 1, at: 1 }], pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null }, error: 'ECONNRESET at x:9' }),
    task({ id: 'n', status: 'completed', result: { pipeline: true, accepted: false, tools: 1 }, pipeline: { maxLoops: 1, merge: false, plan: null, evidence: [], audit: null } }),
    task({ id: 'i', status: 'interrupted' }), { id: 'u', status: 'unreadable' }] });
  await openCode(server, { flags: FLAGS, routes: c.routes }, async (d) => {
    assert.match(d.q('[data-task-id="u"]').textContent, /record can.t be read/, 'the list cannot hold it, so New task says it');
    const said = { b: [/Blocked before the coding assistant started/, /The task stopped with an error\./], n: [/the change was not accepted/], i: [/Interrupted before it finished/], u: [/record can.t be read/] };
    for (const [id, words] of Object.entries(said)) {
      await d.goTo(`#/code/p1/${id}`);
      for (const re of words) assert.match(d.q(`[data-task-id="${id}"]`).textContent, re, id);
      assert.doesNotMatch(d.text(), /ECONNRESET/);
    }
  });
});

test('a failed refresh keeps what was shown and says it may be out of date', async () => {
  const c = codeServer({ tasks: [task()] });
  await openCode(server, { flags: FLAGS, task: 't1', routes: c.routes }, async (d) => {
    c.fail.read = true;
    await d.settle(200);
    assert.match(d.text(), /may be out of date/);
    assert.ok(d.q('[data-task-id="t1"]'));
    assert.doesNotMatch(d.text(), /\/api\//);
  });
});
