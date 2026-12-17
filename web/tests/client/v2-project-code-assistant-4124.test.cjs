'use strict';
// #4124: Project Code tab always renders a Coding assistant picker when harnesses exist (even 1),
// never leaves an orphan "Coding assistant" label, and disables Start task + prompt with a clear
// plain-language unavailable note when no coding assistant is configured.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');
const { openProject } = require('./v2-project-world.cjs');
const { codeServer } = require('./v2-code-fixtures.cjs');
const FLAGS = { codeHarness: true };
const choose = (d, sel, value) => d.act(() => {
  const win = sel.ownerDocument.defaultView;
  Object.getOwnPropertyDescriptor(win.HTMLSelectElement.prototype, 'value').set.call(sel, value);
  sel.dispatchEvent(new win.Event('change', { bubbles: true }));
});

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('#4124: single built-in harness renders Coding assistant picker with Built-in assistant (no orphan label) and starts task', async () => {
  const c = codeServer({ harnesses: [{ id: 'pi', label: 'pi', version: '1.0' }] });
  await openProject(server, { flags: FLAGS, tab: 'code', routes: c.routes }, async (d) => {
    const sel = d.q('select[aria-label="Coding assistant"]');
    assert.ok(sel, 'Coding assistant select must render even with a single harness');
    assert.equal(sel.value, 'pi');
    assert.deepEqual([...sel.querySelectorAll('option')].map((o) => o.textContent), ['Built-in assistant']);
    assert.doesNotMatch(d.text(), /Coding assistant:\s*Coding assistant/);

    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Fix tests');
    const startBtn = d.button('Start task');
    assert.equal(startBtn.disabled, false);
    await d.click(startBtn);
    await d.settle(100);
    assert.equal(c.starts.length, 1);
    assert.equal(c.starts[0].harness, 'pi');
  });
});

test('#4124: multiple harnesses allow picking a specific coding assistant', async () => {
  const c = codeServer({
    harnesses: [
      { id: 'pi', label: 'pi', version: '1.0' },
      { id: 'claude-code', label: 'Claude Code', version: '2.0' },
    ],
  });
  await openProject(server, { flags: FLAGS, tab: 'code', routes: c.routes }, async (d) => {
    const sel = d.q('select[aria-label="Coding assistant"]');
    assert.ok(sel);
    assert.deepEqual([...sel.querySelectorAll('option')].map((o) => o.textContent), ['Built-in assistant', 'Claude Code']);
    await choose(d, sel, 'claude-code');
    await d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Review module');
    await d.click(d.button('Start task'));
    await d.settle(100);
    assert.equal(c.starts.length, 1);
    assert.equal(c.starts[0].harness, 'claude-code');
  });
});

test('#4124: zero harnesses renders clear unavailable note and disables prompt + Start task', async () => {
  const c = codeServer({ harnesses: [] });
  await openProject(server, { flags: FLAGS, tab: 'code', routes: c.routes }, async (d) => {
    assert.equal(d.q('select[aria-label="Coding assistant"]'), null, 'no empty select when zero harnesses');
    const status = d.q('[data-no-harness]');
    assert.ok(status, 'unavailable status pill rendered under Coding assistant');
    assert.match(status.textContent, /None set up on this server/);
    assert.match(d.text(), /No coding assistant is set up on this server/);
    assert.equal(d.q('select[aria-label="How it prepares"]').disabled, true);
    assert.equal(d.q('textarea[aria-label="What the task should do"]').disabled, true);
    assert.equal(d.button('Start task').disabled, true);
    const link = d.q('a[href="#/settings/agent-providers"]');
    assert.ok(link, 'Open Settings link rendered when no coding assistant is configured');
  });
});
