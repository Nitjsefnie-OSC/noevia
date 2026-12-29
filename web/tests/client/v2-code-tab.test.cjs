'use strict';
// Code as a tab of its own (owner, 23 Dec 2026): in the phone's bar and the slim menu for whoever has Code, its menu with the tasks of all projects, the count
// of tasks that wait, the old addresses, a server without GET /api/code/tasks, and the reason while the account is locked after a Diary read. jsdom through Vite SSR
// (not a real browser: qa/v2-code-tab.cjs looks at sizes); synthetic data.
if (!globalThis.DOMRect) { globalThis.DOMRect = class { constructor(x = 0, y = 0, w = 0, h = 0) { Object.assign(this, { x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }); } }; }
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom, json } = require('./v2-dom-harness.cjs');
const { openCode, count } = require('./v2-project-world.cjs');
const { task, APPROVAL, codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const NOW = Date.now();
const row = (id, projectId, status, min, over = {}) => ({ id, projectId, projectName: { p1: 'Kitchen', p2: 'Garage' }[projectId], title: `Task ${id}`, status, stage: null, updatedAt: NOW - min * 60000, approvalAction: null, ...over });
const ROWS = [row('a', 'p1', 'completed', 90), row('b', 'p2', 'waiting_approval', 5, { approvalAction: 'edit_file' }), row('c', 'p1', 'running', 10), row('d', 'p2', 'failed', 3000)];
const project = (id, name) => ({ id, name, goal: '', instructions: '', memories: [], files: [], chats: [], createdAt: 1, updatedAt: 1 });
const missing = () => json({ error: 'Not found.' }, 404);
/** The whole shell. `tasks`: what GET /api/code/tasks answers (a response, or rows). */
async function shell({ role = 'admin', phone = false, flags = { codeHarness: true }, hash = '#/chat', tasks = ROWS, active = ROWS.filter((r) => ['running', 'waiting_approval'].includes(r.status)), routes = () => undefined } = {}, fn) {
  const c = codeServer();
  const handler = (rel, method, body) => {
    const own = routes(rel, method, body); if (own !== undefined) return own;
    if (rel === '/api/workspace') return { chats: [], freeChats: [], projects: [project('p1', 'Kitchen'), project('p2', 'Garage')], folders: [] };
    if (rel === '/api/features') return { flags, features: [] };
    if (rel === '/api/code/tasks') return typeof tasks === 'function' ? tasks() : { tasks, total: tasks.length };
    if (rel === '/api/code/active') return role === 'admin' ? { tasks: active, total: active.length } : json({ error: 'Administrator required' }, 403);
    return c.routes(rel, method, body);
  };
  return withDom(server, { role, hash, handler }, async (d) => {
    d.w.matchMedia = (q) => ({ matches: phone && q === '(max-width: 767px)', addEventListener() {}, removeEventListener() {} });
    (await d.ssr('/src/shared/request-cache.ts')).clearRequestCache();
    const { setModeIntent } = await d.ssr('/src/v2/shell/mode-intent.ts'); setModeIntent('classic');
    const { AppShell } = await d.ssr('/src/v2/shell/AppShell.tsx');
    const { WorkspaceProvider } = await d.ssr('/src/v2/data/workspace.tsx');
    const { ActiveTasksProvider } = await d.ssr('/src/v2/data/active-tasks.tsx');
    const { AgentsAvailabilityProvider } = await d.ssr('/src/v2/data/agents-availability.tsx');
    const { UnfinishedProvider } = await d.ssr('/src/v2/lib/unfinished.tsx');
    const E = d.React.createElement;
    await d.mount(E(UnfinishedProvider, null, E(WorkspaceProvider, null, E(ActiveTasksProvider, null, E(AgentsAvailabilityProvider, null, E(AppShell))))));
    await d.settle(400);
    const goTo = async (to) => { await d.act(async () => { d.w.location.hash = to; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); }); await d.settle(250); };
    return fn({ ...d, goTo });
  });
}
const slim = (d) => d.qa('[data-slim-menu] a').map((a) => a.dataset.mode);
const bar = (d) => d.qa('[data-phone-tabs] button').map((b) => b.dataset.phoneTab);
const menu = (d) => d.q('[data-rail-list="code"]');
const rowsIn = (el) => [...el.querySelectorAll('section')].map((s) => [s.getAttribute('aria-label'), [...s.querySelectorAll('[data-task-id]')].map((x) => x.dataset.taskId).join('')]);
const listed = (d) => rowsIn(menu(d));

test('Code sits between Chat and Diary, on both screens; without the server\'s switch it is not there and nothing is asked', async () => {
  await shell({}, async (d) => { assert.deepEqual(slim(d), ['classic', 'code', 'diary', 'make', 'settings']); });
  await shell({ phone: true }, async (d) => { assert.deepEqual(bar(d), ['diary', 'classic', 'code', 'settings']); });
  for (const phone of [false, true]) {
    await shell({ phone, flags: {} }, async (d) => {
      assert.ok(!slim(d).includes('code') && !bar(d).includes('code'));
      assert.equal(count(d.requests, /\/code/), 0);
      await d.goTo('#/code');
      assert.ok(d.q('[data-code-off]'), 'the address says why');
      assert.match(d.q('[data-code-off]').textContent, /Code is switched off/);
    });
  }
});

const BY_NEED = [['Waiting for you', 'b'], ['Working', 'c'], ['Earlier', 'ad']];
test('the menu lists the tasks of all projects by what they need, the newest first; a row says which project it is listed under, how it stands and since when', async () => {
  await shell({ hash: '#/code' }, async (d) => {
    assert.deepEqual(listed(d), BY_NEED);
    const said = (id) => [...menu(d).querySelectorAll(`[data-task-id="${id}"] .code-row-words > span, [data-task-id="${id}"] .code-row-end`)].map((x) => x.textContent);
    assert.deepEqual(said('b').map((x) => x.replace(/\s/g, ' ')), ['Task b', 'Garage', 'Waiting 5 min']);
    assert.deepEqual(said('c'), ['Task c', 'Kitchen', 'Working'], 'since when is not known, so it is not said');
    assert.deepEqual(said('a').map((x) => x.replace(/\s/g, ' ')), ['Task a', 'Kitchen', '2 h']);
    assert.match(said('d')[2], /^failed · \S/);
    assert.equal(d.q('[data-rail-mode="code"] .side-top button').textContent, 'New task');
    await d.click(menu(d).querySelector('[data-task-id="b"]'));
    assert.equal(d.w.location.hash, '#/code/p2/b');
    await d.settle(100);
    assert.equal(menu(d).querySelector('[data-task-id="b"]').getAttribute('aria-current'), 'page');
  });
});

test('a row names the folder where it is known, from the server or from this device, before the project; the search finds it', async () => {
  const { rememberFolder } = await server.ssrLoadModule('/src/v2/data/code-folder.ts');
  await shell({ hash: '#/chat', tasks: [{ ...ROWS[0], folder: { id: 'f1', name: 'soup-app' } }, ROWS[2], ROWS[3]] }, async (d) => {
    rememberFolder('u1', 'c', 'garden-app');
    await d.goTo('#/code');
    const under = (id) => menu(d).querySelector(`[data-task-id="${id}"] .code-row-words > span + span`).textContent;
    assert.deepEqual(['a', 'c', 'd'].map(under), ['soup-app · Kitchen', 'garden-app · Kitchen', 'Garage']);
    await d.setValue(menu(d).querySelector('input[type="search"]'), 'garden');
    assert.deepEqual(listed(d), [['Working', 'c']]);
  });
});

test('which folder a task works in is kept for the account that started it: another one on this browser sees none of it, and a list without an account goes', async () => {
  const { rememberFolder } = await server.ssrLoadModule('/src/v2/data/code-folder.ts');
  await shell({ hash: '#/chat', tasks: [ROWS[0], ROWS[2]] }, async (d) => {
    const LOOSE = 'noevia.v2.codeTaskFolders';
    d.w.localStorage.setItem(LOOSE, JSON.stringify([['a', 'nobodys']]));
    rememberFolder('someone-else', 'c', 'their-folder');
    await d.goTo('#/code');
    const under = (id) => menu(d).querySelector(`[data-task-id="${id}"] .code-row-words > span + span`).textContent;
    assert.deepEqual(['a', 'c'].map(under), ['Kitchen', 'Kitchen']);
    assert.doesNotMatch(d.text(), /nobodys|their-folder/);
    assert.equal(d.w.localStorage.getItem(LOOSE), null, 'dropped');
    assert.match(d.w.localStorage.getItem(`${LOOSE}.someone-else`), /their-folder/, 'the other account keeps its own');
    await d.goTo('#/code/p1/c');
    assert.ok(!d.q('[data-code-folder]'), 'nor on the task itself');
  });
});

test('a task in the engine\'s queue says so, in the list and on its page, without amber and not under "Waiting for you"; Stop works; no stage, or one nobody knows, is Working and never printed', async () => {
  for (const [stage, says] of [['waiting_engine', 'Waiting for the engine'], [null, 'Working'], ['frobnicating', 'Working']]) {
    const nothing = { steps: [], assistantOutput: null };
    const c = codeServer({ tasks: [task({ id: 'c', stage, ...nothing })] });
    await shell({ hash: '#/code/p1/c', tasks: [{ ...ROWS[2], stage }], active: [{ ...ROWS[2], stage }], routes: (rel, m, b) => (rel.startsWith('/api/projects/p1/code') ? c.routes(rel, m, b) : undefined) }, async (d) => {
      assert.deepEqual(listed(d), [['Working', 'c']], `${stage}: not among those that wait for him`);
      const end = menu(d).querySelector('[data-task-id="c"] .code-row-end');
      assert.deepEqual([end.textContent, end.dataset.stands], [says, 'working']);
      const queued = stage === 'waiting_engine';
      assert.equal(d.q('main [data-waits-engine]')?.textContent ?? '', queued ? 'This starts as soon as the engine is free.' : '');
      assert.match(d.q('.code-box-busy').textContent, queued ? /^A task is waiting for the engine\./ : /^A task is working\./);
      assert.doesNotMatch(d.text(), /waiting_engine|frobnicating|Novie or a chat/);
      assert.doesNotMatch(d.text(), /ended before it began/, 'it has not ended');
      await d.click(d.q('main button[aria-label="Stop this task…"]') ?? d.qa('main button').find((b) => b.textContent === 'Stop'));
      await d.click(d.qa('[role="alertdialog"] button').find((b) => b.textContent === 'Stop task')); await d.settle(100);
      assert.equal(c.cancels, 1, 'Stop works');
    });
  }
  // It had begun and waits again.
  await openCode(server, { flags: { codeHarness: true }, task: 't1', routes: codeServer({ tasks: [task({ stage: 'waiting_engine' })] }).routes }, async (d) => assert.equal(d.q('[data-waits-engine]').textContent, 'This goes on as soon as the engine is free.'));
});

test('from a project\'s page, or with the list narrowed to it, the next task is listed under that project, not the one used last; the start page names it', async () => {
  const WHAT = 'textarea[aria-label="What the task should do"]';
  const done = [ROWS[0], ROWS[3]];
  for (const phone of [false, true]) for (const from of ['its page', 'the list']) {
    const c = codeServer({ tasks: [task({ id: 'a', status: 'completed' })], repositories: [{ id: 'api' }] });
    await shell({ phone, hash: '#/chat', active: [], tasks: done, routes: (rel, m, b) => (/projects\/p[12]\/code$/.test(rel) ? c.routes('/api/projects/p1/code', m, b) : undefined) }, async (d) => {
      const at = `${from}, phone ${phone}`;
      const { writePref } = await d.ssr('/src/v2/lib/persist.ts');
      writePref('codeOnly', ''); writePref('codeProject', 'p2');
      if (from === 'its page') { await d.goTo('#/projects/p1'); await d.click(await d.waitFor(() => d.q('[data-project-code]'), { what: 'the line' })); await d.settle(300); }
      else {
        await d.goTo(phone ? '#/code' : '#/code/new');
        if (!phone) assert.equal(d.q('[data-start-under]').textContent, 'Listed under: Garage', 'the one used last');
        await d.click(d.q('[data-code-only]')); await d.click(await d.waitFor(() => d.q('[data-only="p1"]'), { what: 'the projects' })); await d.settle(150);
      }
      if (phone) { await d.click(d.q('[data-code-new]')); await d.settle(300); }
      assert.equal((await d.waitFor(() => d.q('[data-start-under]'), { what: `the project on the page (${at})` })).textContent, 'Listed under: Kitchen', at);
      await d.setValue(d.q(WHAT), 'For Kitchen'); await d.click(d.q('main button[aria-label="Start task"]')); await d.settle(300);
      assert.deepEqual(d.requests.filter((r) => r.method === 'POST' && /\/code$/.test(r.url)).map((r) => r.url), ['/api/projects/p1/code'], at);
      writePref('codeOnly', ''); writePref('codeProject', '');
    });
  }
});

test('narrowed to one project, the list still says that a task waits in another, and leads there', async () => {
  await shell({ hash: '#/code' }, async (d) => {
    await d.click(menu(d).querySelector('[data-code-only]')); await d.click(await d.waitFor(() => d.q('[data-only="p1"]'), { what: 'the projects' })); await d.settle(60);
    const note = menu(d).querySelector('[data-waits-elsewhere]');
    assert.match(note.textContent, /^1 task waits for you in another project\./);
    await d.click(note.querySelector('button')); await d.settle(60);
    assert.deepEqual(listed(d), BY_NEED);
    assert.ok(!menu(d).querySelector('[data-waits-elsewhere]'));
    const { writePref } = await d.ssr('/src/v2/lib/persist.ts'); writePref('codeOnly', ''); writePref('codeProject', '');
  });
});

test('search looks through titles and projects; All projects narrows to one, on this device; nothing found says so', async () => {
  await shell({ hash: '#/code' }, async (d) => {
    const find = menu(d).querySelector('input[type="search"]');
    await d.setValue(find, 'garage');
    assert.deepEqual(listed(d), [['Waiting for you', 'b'], ['Earlier', 'd']]);
    await d.setValue(find, 'TASK C');
    assert.deepEqual(listed(d), [['Working', 'c']]);
    await d.setValue(find, 'nothing like it');
    assert.deepEqual(listed(d), []);
    assert.match(menu(d).textContent, /No task matches\./);
    await d.setValue(find, '');
    const chip = () => menu(d).querySelector('[data-code-only]');
    assert.equal(chip().textContent, 'All projects');
    await d.click(chip());
    await d.waitFor(() => d.q('[data-only="p2"]'), { what: 'the projects' });
    assert.deepEqual(d.qa('[data-only]').map((b) => b.textContent), ['All projects', 'Garage', 'Kitchen']);
    await d.click(d.q('[data-only="p2"]')); await d.settle(60);
    assert.equal(chip().textContent, 'Garage');
    assert.deepEqual(listed(d), [['Waiting for you', 'b'], ['Earlier', 'd']]);
    const { writePref } = await d.ssr('/src/v2/lib/persist.ts');
    const { readPref } = await d.ssr('/src/v2/lib/persist.ts');
    assert.equal(readPref('codeProject', ''), 'p2', 'New follows it');
    writePref('codeOnly', 'gone'); await d.goTo('#/chat'); await d.goTo('#/code');
    assert.deepEqual(listed(d), BY_NEED, 'a project without tasks hides nothing');
    writePref('codeOnly', ''); writePref('codeProject', '');
  });
  await shell({ hash: '#/code', tasks: [ROWS[0]] }, async (d) => assert.ok(!menu(d).querySelector('[data-code-only]'), 'one project is no choice'));
  await shell({ hash: '#/code', tasks: [], active: [] }, async (d) => assert.ok(!menu(d).querySelector('input[type="search"]'), 'nothing to search'));
});

test('the search finds a letter with its accent beside it (#4704)', async () => {
  const two = 'Zu\u0308rich', one = 'Z\u00fcrich';
  await shell({ hash: '#/code', tasks: [row('a', 'p1', 'completed', 90, { title: one }), row('d', 'p2', 'failed', 3000, { projectName: two }), row('e', 'p2', 'failed', 3100)] }, async (d) => {
    for (const typed of [two, one]) {
      await d.setValue(menu(d).querySelector('input[type="search"]'), typed);
      assert.deepEqual(listed(d), [['Earlier', 'ad']]);
    }
  });
});

test('many earlier tasks: thirty, and the rest on request; the open one is always there', async () => {
  const many = Array.from({ length: 40 }, (_, i) => row(`m${i}`, 'p1', 'completed', i + 1));
  await shell({ hash: '#/code/p1/m39', tasks: many }, async (d) => {
    const n = () => menu(d).querySelectorAll('[data-task-id]').length;
    assert.equal(n(), 31);
    assert.ok(menu(d).querySelector('[data-task-id="m39"][aria-current="page"]'));
    await d.click(d.byText('button', 'Show all 40'));
    assert.equal(n(), 40);
  });
});

test('on a phone Code opens on the list; New task and a task are pages, whose menu holds the same list', async () => {
  await shell({ phone: true, hash: '#/code' }, async (d) => {
    const page = d.q('main [data-code-page="list"]');
    assert.deepEqual(rowsIn(page), BY_NEED);
    await d.click(d.q('main button[aria-label="New task"]'));
    await d.settle(200);
    assert.equal(d.w.location.hash, '#/code/new');
    assert.ok(d.q('main [data-code-box]'));
    await d.click(d.q('[data-phone-tab="code"]'));
    await d.waitFor(() => d.q('[role="dialog"][data-phone-menu="code"] [data-task-id="c"]'), { what: 'the menu' });
    await d.click(d.q('[data-phone-menu="code"] [data-task-id="c"]'));
    await d.settle(400);
    assert.equal(d.w.location.hash, '#/code/p1/c');
    assert.ok(!d.q('[role="dialog"][data-phone-menu]'));
  });
});

test('Code says how many tasks wait for him, not how many work, and without a badge; Agents says nothing of them', async () => {
  for (const phone of [false, true]) {
    const entry = (d, code = true) => d.q(phone ? `[data-phone-tab="${code ? 'code' : 'agent'}"]` : `[data-slim-menu] [data-mode="${code ? 'code' : 'agent'}"]`);
    await shell({ phone }, async (d) => {
      assert.match(entry(d).textContent, /^Code1 waiting for you$/);
      assert.equal(d.qa('.slim-badge, .tbadge').length, 0);
    });
    await shell({ phone, active: [ROWS[2]] }, async (d) => { assert.equal(entry(d).textContent, 'Code', 'one works, none waits'); });
  }
});

test('a member on a phone reads on the list who starts a task, with and without tasks; an administrator does not', async () => {
  const LINE = /Only an administrator can start or answer tasks\./;
  await shell({ phone: true, role: 'member', hash: '#/code', tasks: [] }, async (d) => {
    const page = d.q('main [data-code-page="list"]');
    assert.match(page.textContent, /No tasks yet\. When an administrator starts one, it shows here\./);
    assert.match(page.textContent, LINE);
  });
  await shell({ phone: true, role: 'member', hash: '#/code', tasks: [ROWS[0]] }, async (d) => { const page = d.q('main [data-code-page="list"]'); assert.ok(page.querySelector('[data-task-id="a"]')); assert.match(page.textContent, LINE); });
  await shell({ phone: true, hash: '#/code', tasks: [], active: [] }, async (d) => assert.doesNotMatch(d.q('main [data-code-page="list"]').textContent, /administrator/));
});

test('a server without the list: an administrator gets the unfinished tasks, told so, and no error', async () => {
  for (const status of [404, 405]) {
    await shell({ hash: '#/code', tasks: () => json({ error: 'x' }, status) }, async (d) => {
      assert.deepEqual(listed(d), [['Waiting for you', 'b'], ['Working', 'c']]);
      assert.match(menu(d).textContent, /Only unfinished tasks are listed here/);
      assert.ok(!menu(d).querySelector('[role="alert"]'));
      assert.equal(count(d.requests, /\/api\/code\/tasks$/), 1, 'not asked again');
    });
  }
});

test('a list that fails says so, keeps what was shown, and can be asked again; it is not taken for an older server', async () => {
  let fail = true;
  await shell({ hash: '#/code', tasks: () => (fail ? json({ error: 'boom' }, 500) : { tasks: ROWS, total: 4 }) }, async (d) => {
    assert.match(menu(d).querySelector('[role="alert"]').textContent, /Could not load the tasks\./);
    assert.doesNotMatch(menu(d).textContent, /boom/);
    fail = false;
    await d.click(menu(d).querySelector('[role="alert"] button'));
    await d.settle(100);
    assert.deepEqual(listed(d), BY_NEED);
  });
});

test('a member has Code once the server lets them read a list, new server or old; one it refuses has not, and gets no error', async () => {
  const mine = codeServer({ tasks: [task({ id: 'm1', status: 'completed', task: 'Tidy the readme' })] });
  await shell({ role: 'member', tasks: [ROWS[0]] }, async (d) => {
    assert.ok(slim(d).includes('code'));
    assert.equal(count(d.requests, /\/api\/code\/active/), 0);
    await d.goTo('#/code');
    assert.deepEqual(listed(d), [['Earlier', 'a']]);
    assert.ok(!d.byText('button', 'New task') && !d.q('[data-code-new]'), 'only an administrator starts one');
  });
  const old = { role: 'member', tasks: missing };
  await shell({ ...old, routes: (rel, m, b) => (rel === '/api/projects/p1/code' ? mine.routes(rel, m, b) : rel === '/api/projects/p2/code' ? missing() : undefined) }, async (d) => {
    assert.ok(slim(d).includes('code'));
    await d.goTo('#/code');
    assert.deepEqual(listed(d), [['Earlier', 'm1']]);
  });
  await shell({ ...old, routes: (rel) => (/^\/api\/projects\/p\d\/code$/.test(rel) ? json({ error: 'Administrator required' }, 403) : undefined) }, async (d) => {
    assert.ok(!slim(d).includes('code'));
    assert.doesNotMatch(d.text(), /Administrator required/);
  });
});

test('an address with only a task opens it in its project; one that leads nowhere says so and leads to the tasks', async () => {
  for (const phone of [false, true]) {
    await shell({ phone, hash: '#/code/b' }, async (d) => {
      await d.waitFor(() => d.w.location.hash === '#/code/p2/b', { what: 'the project of the task' });
    });
    await shell({ phone, hash: '#/code/99999999-9999-4999-8999-999999999999' }, async (d) => {
      const note = await d.waitFor(() => d.q('main .code-note[role="status"]'), { what: 'the note' });
      assert.match(note.textContent, /^There is no task and no project at this address\./);
      await d.click([...note.querySelectorAll('button')].find((b) => b.textContent === 'To the tasks'));
      await d.settle(250);
      assert.equal(d.w.location.hash, '#/code');
      assert.ok(!d.q('main .code-note'));
    });
  }
});

test('the old address of a project\'s code opens the same project here', async () => {
  await shell({ hash: '#/projects/p2/code', tasks: ROWS }, async (d) => {
    assert.equal(d.w.location.hash, '#/code/p2');
    await d.goTo('#/projects/p1/code');
    assert.equal(d.w.location.hash, '#/code/p1');
    await d.click(d.q('[data-code-folder-choice]'));
    await d.waitFor(() => d.q('[data-under]')?.textContent === 'Listed under: Kitchen', { what: 'the project it is listed under' });
  });
  const { renamedHash } = await server.ssrLoadModule('/src/v2/lib/entry-routes.ts');
  assert.equal(renamedHash('#/projects/p1'), null);
  assert.equal(renamedHash('#/projects/p1/research'), null);
});

// Novie's Diary switch as the server says it: on, with the jobs nobody is signed in for paused.
const SWITCH_ON = { available: true, enabled: true, state: 'on', candidateTokens: [], jobsPaused: true };
const withSwitch = (routes) => (rel, m, b) => (rel === '/api/diary/hermes-bridge/novie-switch' ? SWITCH_ON : routes(rel, m, b));
const locked = () => json({ error: 'diary_tainted_external_refused' }, 403);
const LOCKED = /Code is locked after a Diary read/;

test('Novie may use the Diary and background jobs are paused: his own code tasks are not. Nothing is said, the switch is not asked, Start works', async () => {
  const c = codeServer({ tasks: [] });
  await openCode(server, { flags: { codeHarness: true }, routes: withSwitch(c.routes) }, async (d) => {
    assert.ok(!d.q('[data-code-paused]'));
    assert.doesNotMatch(d.text(), /paused/i);
    assert.equal(count(d.requests, /novie-switch/), 0);
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.deepEqual(c.starts.map((s) => s.prompt), ['Do it']);
    assert.equal(d.w.location.hash, '#/code/p1/t1');
    assert.ok(!d.q('[data-code-paused]'));
  });
});

test('the server refuses with the Diary lock, a read, a start or an answer: that is said, never "only an administrator"; it goes with the next one that works', async () => {
  // The whole account locked: the server reads out nothing about code either.
  await openCode(server, { flags: { codeHarness: true }, routes: (rel) => (/\/code/.test(rel) ? locked() : undefined) }, async (d) => {
    assert.match(d.q('[data-code-paused]').textContent, LOCKED);
    assert.doesNotMatch(d.text(), /isn't available|diary_tainted/);
  });
  // The menu, on this server and on one without the full list.
  for (const tasks of [locked, missing]) {
    await shell({ hash: '#/code', tasks, routes: (rel) => (/\/code\/active|projects\/p\d\/code/.test(rel) ? locked() : undefined) }, async (d) => {
      assert.match(menu(d).textContent, LOCKED);
      assert.ok(!menu(d).querySelector('[role="alert"]'));
    });
  }
  const c = codeServer({ fail: { start: { status: 403, error: 'diary_tainted_external_refused' } } });
  await openCode(server, { flags: { codeHarness: true }, routes: withSwitch(c.routes) }, async (d) => {
    assert.ok(!d.q('[data-code-paused]'), 'nothing to say before');
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Do it');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.match(d.q('[data-code-paused]').textContent, LOCKED);
    assert.doesNotMatch(d.text(), /Only an administrator|diary_tainted/);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').value, 'Do it', 'his words stay');
    c.fail.start = null;
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.equal(c.starts.length, 2);
    assert.equal(d.w.location.hash, '#/code/p1/t1', 'a start that works');
    assert.ok(!d.q('[data-code-paused]'), 'and nothing says locked any more');
  });
  const asks = codeServer({ tasks: [task({ status: 'waiting_approval', approval: APPROVAL })] });
  let shut = false;
  await openCode(server, { flags: { codeHarness: true }, task: 't1', routes: (rel, m, b) => { if (/approve$/.test(rel)) shut = true; return shut && /\/code/.test(rel) ? locked() : asks.routes(rel, m, b); } }, async (d) => {
    await d.click(d.button('Allow once'));
    await d.settle(100);
    assert.match(d.q('[role="alert"]').textContent, LOCKED);
    shut = false;
    await d.settle(200);
    assert.ok(!d.q('[role="alert"]'), 'over: nothing says locked any more');
  });
});

test('the lock is cleared: the notice goes, on coming back from Settings and by itself', async () => {
  const { AGAIN } = await server.ssrLoadModule('/src/v2/lib/poll.ts');
  for (const settings of [true, false]) {
    const said = settings ? 'Settings' : 'by itself';
    let on = true; const c = codeServer({ tasks: [] });
    AGAIN.ms = settings ? 10_000 : 40;
    try {
      await shell({ hash: '#/code/p1', tasks: () => (on ? locked() : { tasks: [], total: 0 }), routes: withSwitch((rel, m, b) => (/^\/api\/projects\/p\d\/code/.test(rel) ? (on ? locked() : c.routes(rel, m, b)) : undefined)) }, async (d) => {
        await d.settle(200);
        assert.ok(d.q('main [data-code-paused]'), `${said}: locked, and said so while it is`);
        if (settings) await d.goTo('#/settings/account');
        on = false;
        if (settings) await d.goTo('#/code/p1');
        await d.settle(500);
        assert.ok(d.q('[data-code-box]'), `${said}: the box`);
        assert.ok(!d.q('main [data-code-paused]'), said);
        if (!settings) assert.doesNotMatch(d.text(), LOCKED, `${said}: the menu too`);
      });
    } finally { AGAIN.ms = 10_000; }
  }
});

test('a member whose first read got no answer is told so, is asked for again, and then has Code', async () => {
  const { AGAIN } = await server.ssrLoadModule('/src/v2/lib/poll.ts');
  const mine = codeServer({ tasks: [task({ id: 'm1', status: 'completed', task: 'Tidy the readme' })] });
  // A new server, and an older one whose projects are asked one by one.
  for (const old of [false, true]) {
    let fail = true;
    AGAIN.ms = 40;
    const down = () => json({ error: 'x' }, 502);
    try {
      await shell({ role: 'member', hash: '#/code', tasks: () => (old ? missing() : fail ? down() : { tasks: [ROWS[0]], total: 1 }),
        routes: (rel, m, b) => (/^\/api\/projects\/p\d\/code$/.test(rel) ? (fail ? down() : mine.routes('/api/projects/p1/code', m, b)) : undefined) }, async (d) => {
        assert.match(d.q('[data-code-unreachable]').textContent, /It will keep trying/);
        assert.ok(!slim(d).includes('code'));
        assert.ok(!d.q('[data-code-off]'), 'no answer is not a no');
        fail = false;
        await d.settle(400);
        assert.ok(slim(d).includes('code'), old ? 'older server' : 'new server');
        assert.ok(!d.q('[data-code-unreachable]'));
        const asked = count(d.requests, /\/api\/code\/tasks$/);
        await d.goTo('#/chat'); await d.settle(200);
        assert.ok(count(d.requests, /\/api\/code\/tasks$/) <= asked + 1, 'answered: not asked on and on');
      });
    } finally { AGAIN.ms = 10_000; }
  }
});

test('the project a task is listed under is chosen with the folder and kept for the next task; from a finished task the box starts a new one in the same project', async () => {
  const c = codeServer({ tasks: [task({ status: 'completed', result: { tools: 1 } })] });
  const routes = (rel, m, b) => c.routes(rel.replace('/projects/p2/', '/projects/p1/'), m, b);
  await openCode(server, { flags: { codeHarness: true }, projects: [project('p1', 'Kitchen'), project('p2', 'Garage')], task: 't1', routes }, async (d) => {
    const box = d.q('textarea[aria-label="What the task should do"]');
    assert.equal(box.placeholder, 'Describe a new task in api');
    await d.setValue(box, 'Do it');
    await d.open('may'); await d.press('Run commands'); await d.shut('may');
    await d.open('folder');
    assert.deepEqual(d.lines(), [['api'], ['web'], ['Listed under: Kitchen']], 'where it works; where it is listed is one line at the end');
    await d.press('Listed under: Kitchen');
    assert.deepEqual(d.lines(), [['Kitchen'], ['Garage']]);
    await d.press('Garage'); await d.settle(100);
    assert.equal(d.w.location.hash, '#/code/new', 'only the box, in the other project');
    assert.equal(d.q('textarea[aria-label="What the task should do"]').value, 'Do it', 'his words go along');
    assert.match(d.q('[data-code-folder-choice]').textContent, /api/, 'and the folder');
    await d.open('may');
    assert.equal(d.q('[data-may="execute_command"]').getAttribute('aria-checked'), 'true', 'and what it may do');
    await d.shut('may');
    await d.open('folder');
    assert.equal(d.q('[data-under]').textContent, 'Listed under: Garage');
    await d.shut('folder');
    await d.click(d.button('Start task')); await d.settle(100);
    assert.equal(count(d.requests, /\/projects\/p2\/code$/, 'POST'), 1);
  });
});
