'use strict';
// #150 / #157: the Operator Console showed the one sample run tree for every session (and for live runs). Rendered in jsdom through
// Vite's SSR pipeline (tests/client/v2-dom-harness.cjs). ConsoleView is exported only so this test can mount it without the unfinished-features switch.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const LIVE = [
  { id: 'live-1', title: 'Live run one', channel: 'ops', state: 'running', elapsed: '1m', bucket: 'active' },
  { id: 'live-2', title: 'Live run two', channel: 'ops', state: 'queued', elapsed: 'queued', bucket: 'today' },
];
const WITH_ARCHIVED = [
  { id: 'live-old', title: 'Archived run', channel: 'ops', state: 'done', elapsed: '9m', bucket: 'today', archived: true },
  ...LIVE,
];

async function consoleView(d, props) {
  const { ConsoleView } = await d.ssr('/src/v2/surfaces/Agents.tsx');
  await d.mount(d.React.createElement(ConsoleView, { focus: null, ...props }));
  await d.settle(100);
}
const session = (d, title) => d.qa('button[aria-pressed]').find((b) => b.textContent.includes(title));

test('live mode: no sample run tree, no sample files or Download, and the first live run is selected', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    await consoleView(d, { tasks: LIVE });
    assert.equal(session(d, 'Live run one').getAttribute('aria-pressed'), 'true');
    assert.equal(session(d, 'Live run two').getAttribute('aria-pressed'), 'false');
    assert.ok(d.q('[data-testid="console-no-run-detail"]'), 'a live run has no sample run detail');
    assert.doesNotMatch(d.text(), /Overseer/);
    assert.ok(d.q('[data-testid="console-no-files"]'), 'the Workspace pane says there are no files');
    assert.doesNotMatch(d.text(), /weekly-2026-48\.md/);
    assert.equal(d.byText('button', 'Download'), undefined);
  });
});

test('live runs that arrive after mount still select the first live run', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    const { ConsoleView } = await d.ssr('/src/v2/surfaces/Agents.tsx');
    await d.mount(d.React.createElement(ConsoleView, { focus: null, tasks: [] }));
    await d.settle(60);
    assert.equal(d.qa('button[aria-pressed]').length, 0);
    assert.ok(d.q('[data-testid="console-no-files"]'));
    await d.mount(d.React.createElement(ConsoleView, { focus: null, tasks: LIVE }));
    await d.settle(60);
    assert.equal(session(d, 'Live run one').getAttribute('aria-pressed'), 'true');
  });
});

test('live mode: a focus id selects that live run and highlights its row', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    await consoleView(d, { tasks: LIVE, focus: 'live-2' });
    assert.equal(session(d, 'Live run two').getAttribute('aria-pressed'), 'true');
    assert.equal(session(d, 'Live run one').getAttribute('aria-pressed'), 'false');
  });
});

test('live mode: focusing an archived run falls back to the first non-archived live run, highlighted', async () => {
  await withDom(server, { role: 'admin' }, async (d) => {
    await consoleView(d, { tasks: WITH_ARCHIVED, focus: 'live-old' });
    assert.equal(session(d, 'Archived run'), undefined, 'archived runs have no Sessions row');
    assert.equal(session(d, 'Live run one').getAttribute('aria-pressed'), 'true');
    assert.equal(session(d, 'Live run two').getAttribute('aria-pressed'), 'false');
    assert.doesNotMatch(d.text(), /Archived run/, 'the archived title is not shown anywhere');
  });
});
