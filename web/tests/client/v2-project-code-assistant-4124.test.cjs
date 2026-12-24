'use strict';
// #4124: the box in Code shows the coding assistants there are (also when there is one), and where none is set up it says so with the way to Settings, keeps Start
// off and sends nothing. The choice never outlives an assistant that is gone.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer } = require('./v2-dom-harness.cjs');
const { openCode } = require('./v2-project-world.cjs');
const { codeServer } = require('./v2-code-fixtures.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });
const PI = { id: 'pi', label: 'pi', version: '0.87.0' };
const picker = (d) => d.q('select[aria-label="Coding assistant"]');
const write = (d) => d.setValue(d.q('textarea[aria-label="What the task should do"]'), 'Add a health check test');
const open = (c, fn) => openCode(server, { flags: { codeHarness: true }, routes: c.routes }, fn);
/** Back from another tab: the page reads the project once more. */
const back = async (d) => { await d.act(async () => { d.w.document.dispatchEvent(new d.w.Event('visibilitychange')); }); await d.settle(80); };

test('one assistant is shown as the choice it is; Start comes on with the first words', async () => {
  await open(codeServer({ harnesses: [PI] }), async (d) => {
    assert.deepEqual([picker(d).options.length, picker(d).value], [1, 'pi']);
    assert.equal(d.q('[data-code-no-harness]'), null);
    assert.equal(d.button('Start task').getAttribute('aria-describedby'), null);
    assert.equal(d.button('Start task').disabled, true);
    await write(d);
    assert.equal(d.button('Start task').disabled, false);
  });
});

test('none set up: the reason and the link to Settings, Start stays off and names the reason, nothing is sent', async () => {
  const c = codeServer({ harnesses: [] });
  await open(c, async (d) => {
    const { cameFromApp } = await d.ssr('/src/v2/shell/came-from-app.ts');
    assert.equal(picker(d), null);
    const note = d.q('#code-no-harness-note');
    assert.match(note.textContent, /None set up on this server/i);
    assert.match(note.textContent, /Settings → Providers/);
    await write(d);
    assert.equal(d.button('Start task').getAttribute('aria-describedby'), 'code-no-harness-note');
    assert.equal(d.button('Start task').disabled, true);
    await d.click(d.button('Start task'));
    assert.equal(c.starts.length, 0);
    await d.click(note.querySelector('a[href="#/settings/agent-providers"]'));
    assert.equal(d.w.location.hash, '#/settings/agent-providers');
    assert.equal(cameFromApp.current, true, 'closing Settings comes back here');
  });
});

test('an assistant set up meanwhile is there on coming back; a chosen one that is gone falls back to one that is there', async () => {
  const c = codeServer({ harnesses: [] });
  await open(c, async (d) => {
    c.harnesses = [PI, { id: 'other', label: 'Other', version: '1' }];
    await back(d);
    assert.equal(picker(d).value, 'pi');
    await d.act(async () => { Object.getOwnPropertyDescriptor(d.w.HTMLSelectElement.prototype, 'value').set.call(picker(d), 'other'); picker(d).dispatchEvent(new d.w.Event('change', { bubbles: true })); });
    assert.equal(picker(d).value, 'other');
    c.harnesses = [PI];
    await back(d);
    assert.equal(picker(d).value, 'pi');
    await write(d);
    await d.click(d.button('Start task'));
    await d.settle(80);
    assert.deepEqual(c.starts.map((s) => s.harness), ['pi']);
  });
});
