'use strict';
// Parity group "Assistants" (docs/qa/v2-parity-matrix-2026-11-29.md H2): the rail entry follows the server's routes, the list, create, edit (name, instructions, tools,
// Spaces, default Space), a change made somewhere else (kept edits), delete with the consequence said, a message to an assistant that starts a chat in its project, and the
// failure wording. Rendered in jsdom against the in-memory server in tests/client/v2-spaces-world.cjs. jsdom is not a real browser; real Chrome shots are in scratch-v2-qa/sonnet-g11.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');
const { makeWorld, mountShell } = require('./v2-spaces-world.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const opts = (world, over = {}) => ({ role: 'admin', hash: '#/assistants', handler: world.handler, ...over });
const railNames = (d) => d.qa('section[aria-label="Surfaces"] button').map((b) => b.textContent.trim());
const cwCalls = (world) => world.calls.filter((c) => c.url.startsWith('/api/specialists'));
const dialogButton = (d, text) => d.byText('[role=dialog] button', text);
const toggle = (d, label) => d.q(`[role=dialog] [role=switch][aria-label="${label}"]`);

test('Assistants has its own gate: with only Spaces on, Assistants does not show and Assistants is never read', async () => {
  const world = makeWorld({ assistants: false });
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    assert.ok(!railNames(d).includes('Assistants'));
    assert.equal(d.w.location.hash, '#/chat');
    assert.match(d.text(), /Assistants are not available on this Noevia/);
    assert.deepEqual(cwCalls(world).map((c) => c.url), ['/api/specialists'], 'only the probe');
  });
});

test('the list shows each assistant with what it may do; an empty list and a failed read are said in plain words', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    assert.match(d.q('h1').textContent, /Assistants/);
    assert.match(d.text(), /Writer/);
    assert.match(d.text(), /Can write to 1 Space · Default: Notes/);
  });
  const empty = makeWorld();
  empty.specialists = [];
  await withDom(server, opts(empty), async (d) => {
    await mountShell(d);
    assert.match(d.text(), /No assistants yet/);
    assert.ok(d.byText('main button', 'New assistant'));
  });
  const failing = makeWorld();
  await withDom(server, opts(failing, { hash: '#/chat' }), async (d) => {
    await mountShell(d);
    failing.failList = 'specialists';
    // Assistants has no sidebar row any more (L38 PR 3); it opens from a link, the search palette or the phone More sheet.
    await d.act(async () => { d.w.location.hash = '#/assistants'; d.w.dispatchEvent(new d.w.HashChangeEvent('hashchange')); });
    await d.settle(150);
    assert.match(d.q('main [role=alert]').textContent, /Your assistants could not be loaded/);
    assert.doesNotMatch(d.text(), /boom|\/api\/|500/);
    failing.failList = null;
    await d.click(d.byText('main button', 'Try again'));
    await d.settle(150);
    assert.match(d.text(), /Writer/);
  });
});

test('create: a name is needed, Spaces and a default can be chosen, and the new assistant opens', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    await d.click(d.byText('main button', 'New assistant'));
    await d.settle(150);
    await d.click(dialogButton(d, 'Create assistant'));
    assert.match(d.q('[role=dialog]').textContent, /Give the assistant a name\./);
    assert.equal(cwCalls(world).filter((c) => c.method === 'POST').length, 0);
    await d.setValue(d.q('[role=dialog] input'), '  Planner ');
    await d.click(d.q('[role=dialog] button[aria-label="Use ◆"]'));
    await d.click(dialogButton(d, 'Green'));
    await d.setValue(d.q('[role=dialog] textarea'), 'Plan my week.');
    assert.equal(toggle(d, 'Web search').getAttribute('aria-checked'), 'false', '#4079: tools are offered on create, none chosen');
    await d.click(toggle(d, 'Notes'));
    await d.click(toggle(d, 'Recipes'));
    assert.match(d.q('[role=dialog]').textContent, /Default Space/, 'a default appears once a Space is allowed');
    await d.click(d.byText('[role=dialog] label', 'Recipes').querySelector('button'));
    await d.click(dialogButton(d, 'Create assistant'));
    await d.settle(250);
    const post = cwCalls(world).find((c) => c.method === 'POST');
    assert.deepEqual(post.body, { name: 'Planner', glyph: '◆', tint: 'success', brief: 'Plan my week.', spaces: ['sp1', 'sp2'], defaultSpace: 'sp2' }, 'trimmed, and no tools key when none is chosen');
    assert.match(d.w.location.hash, /^#\/assistants\/cw10\d$/);
    assert.match(d.q('h1').textContent, /Planner/);
    assert.match(d.text(), /Can write to 2 Spaces · Default: Recipes/);
  });
});

test('a failed create keeps everything typed and says it in a fixed sentence', async () => {
  const world = makeWorld();
  await withDom(server, opts(world), async (d) => {
    await mountShell(d);
    await d.click(d.byText('main button', 'New assistant'));
    await d.settle(100);
    await d.setValue(d.q('[role=dialog] input'), 'Planner');
    world.failNext = 'asst-create';
    await d.click(dialogButton(d, 'Create assistant'));
    await d.settle(150);
    assert.match(d.q('[role=dialog] [role=alert]').textContent, /That did not save\. Your edits are still here; try again\./);
    assert.doesNotMatch(d.text(), /Request failed|boom|\/api\//);
    assert.equal(d.q('[role=dialog] input').value, 'Planner');
    assert.equal(world.specialists.length, 1, 'nothing was made');
  });
});

test('edit sends only what changed, with the revision it is based on; tools can be chosen on an existing assistant', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    assert.match(d.q('h1').textContent, /Writer/);
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(200);
    assert.match(d.q('[role=dialog]').textContent, /Assistant settings/);
    assert.equal(toggle(d, 'Web search').getAttribute('aria-checked'), 'true');
    assert.equal(toggle(d, 'Files').getAttribute('aria-checked'), 'false');
    await d.setValue(d.q('[role=dialog] textarea'), 'Keep notes tidy and short.');
    await d.click(toggle(d, 'Files'));
    await d.click(dialogButton(d, 'Save'));
    await d.settle(250);
    const patch = cwCalls(world).find((c) => c.method === 'PATCH');
    assert.deepEqual(patch.body, { revision: 1, brief: 'Keep notes tidy and short.', toolboxes: ['web', 'files'] });
    assert.equal(d.q('[role=dialog]'), null, 'the form closes');
    assert.match(d.text(), /Keep notes tidy and short\./);
    // Nothing changed: Save sends nothing.
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(100);
    const patches = cwCalls(world).filter((c) => c.method === 'PATCH').length;
    await d.click(dialogButton(d, 'Save'));
    await d.settle(100);
    assert.equal(cwCalls(world).filter((c) => c.method === 'PATCH').length, patches);
  });
});

test('leaving the form with typed edits asks first; Cancel is a choice and does not', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(100);
    await d.setValue(d.q('[role=dialog] input'), 'Writer 2');
    await d.click(d.byText('[role=dialog] button', 'Close'));
    assert.match(d.q('[role=alertdialog]').textContent, /Discard your changes\?/);
    await d.click(d.byText('[role=alertdialog] button', 'Cancel'));
    assert.equal(d.q('[role=dialog] input').value, 'Writer 2', 'still here');
    await d.click(dialogButton(d, 'Cancel'));
    assert.equal(d.q('[role=dialog]'), null);
    assert.equal(world.specialists[0].name, 'Writer');
  });
});

test('an assistant changed somewhere else: it is reloaded, the typed edits are kept on top, and Save applies them', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(100);
    await d.setValue(d.q('[role=dialog] input'), 'Scribe');
    world.specialists[0].brief = 'Changed elsewhere.'; world.cwRevision += 4;
    await d.click(dialogButton(d, 'Save'));
    await d.settle(250);
    assert.match(d.q('[role=dialog]').textContent, /changed somewhere else\. It was reloaded and your edits are still here/);
    assert.equal(d.q('[role=dialog] input').value, 'Scribe');
    assert.equal(d.q('[role=dialog] textarea').value, 'Changed elsewhere.', 'the newer text of a field I did not touch');
    assert.equal(world.specialists[0].name, 'Writer', 'nothing was overwritten yet');
    await d.click(dialogButton(d, 'Save'));
    await d.settle(250);
    assert.equal(world.specialists[0].name, 'Scribe');
    assert.equal(world.specialists[0].brief, 'Changed elsewhere.');
  });
});

test('delete says what goes: the assistant and its conversation, not the pages it saved; and it asks before sending', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(100);
    await d.click(dialogButton(d, 'Delete assistant'));
    const ask = d.q('[role=alertdialog]');
    assert.match(ask.textContent, /Delete “Writer”\?/);
    assert.match(ask.textContent, /The assistant and its conversation are deleted for good\. Pages it saved to Spaces stay\./);
    assert.equal(cwCalls(world).filter((c) => c.method === 'DELETE').length, 0);
    world.failNext = 'asst-delete';
    await d.click(d.byText('[role=alertdialog] button', 'Delete assistant'));
    await d.settle(150);
    assert.match(d.q('[role=dialog] [role=alert]').textContent, /The assistant could not be deleted\. Try again\./);
    assert.equal(world.specialists.length, 1);
    await d.click(dialogButton(d, 'Delete assistant'));
    await d.click(d.byText('[role=alertdialog] button', 'Delete assistant'));
    await d.settle(250);
    assert.deepEqual(cwCalls(world).filter((c) => c.method === 'DELETE').pop().body, { revision: 1 });
    assert.equal(world.specialists.length, 0);
    assert.equal(d.w.location.hash, '#/assistants');
    assert.match(d.text(), /No assistants yet/);
  });
});

test('an assistant deleted somewhere else: saving returns to the list instead of failing; an address with no assistant says so', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.q('button[aria-label="Settings for Writer"]'));
    await d.settle(100);
    await d.setValue(d.q('[role=dialog] input'), 'Scribe');
    world.specialists = [];
    await d.click(dialogButton(d, 'Save'));
    await d.settle(250);
    assert.equal(d.w.location.hash, '#/assistants');
  });
  await withDom(server, opts(world, { hash: '#/assistants/nobody' }), async (d) => {
    await mountShell(d);
    assert.match(d.text(), /This assistant is not available/);
  });
});

test('a message to an assistant whose project is not hidden starts a chat in its project; its ongoing conversation and its Spaces open', async () => {
  const world = makeWorld();
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    // noevia-rs#896: the page lists no project chats (an assistant's real project is hidden and server-owned); its one conversation opens from here.
    assert.doesNotMatch(d.text(), /Chats with Writer/);
    const box = d.q('textarea[aria-label="Message"]');
    assert.ok(box, 'the message box is there');
    await d.setValue(box, 'Please tidy my notes.');
    await d.click(d.q('button[aria-label="Send"]'));
    await d.settle(300);
    assert.match(d.w.location.hash, /^#\/chat\/.+/, 'the chat opens');
    // The chat screen takes the queued start and sends it: the first message goes out filed in the assistant's project.
    const sent = d.requests.find((r) => r.url === '/api/chat' && r.method === 'POST');
    assert.ok(sent, 'the first message was sent');
    assert.deepEqual([sent.body.projectId, sent.body.message], ['pj1', 'Please tidy my notes.'], 'filed in the assistant\'s project from the first message');
  });
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.byText('main button', 'Open the ongoing conversation'));
    assert.equal(d.w.location.hash, '#/chat/ch1');
  });
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    await d.click(d.byText('main button', 'Notes'));
    assert.equal(d.w.location.hash, '#/spaces/sp1');
  });
});

test('an assistant the server has not made a conversation for yet says so and offers no message box', async () => {
  const world = makeWorld();
  world.specialists[0].projectId = null; world.specialists[0].chatId = null;
  await withDom(server, opts(world, { hash: '#/assistants/cw1' }), async (d) => {
    await mountShell(d);
    assert.match(d.text(), /The conversation is not ready yet/);
    assert.equal(d.q('textarea[aria-label="Message"]'), null);
  });
});
