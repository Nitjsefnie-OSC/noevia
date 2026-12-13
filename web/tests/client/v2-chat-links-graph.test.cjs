'use strict';
// Slice 13g-c18: Visual one-hop chat links graph rendered client-side from existing chats data.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const CHATS = [
  { id: 'c-in', title: 'Incoming chat', frame: { tags: [], links: ['c-center'] } },
  { id: 'c-center', title: 'Center chat', frame: { tags: ['gpu'], links: ['c-out'] } },
  { id: 'c-out', title: 'Outgoing chat', frame: { tags: [], links: [] } },
  { id: 'c-alone', title: 'Isolated chat', frame: { tags: [], links: [] } },
];

test('ChatLinks renders interactive one-hop SVG graph and opens clicked neighbor', async () => {
  await withDom(server, {}, async (d) => {
    const { ChatLinks } = await d.ssr('/src/v2/components/ChatLinks.tsx');
    const opened = [];
    await d.mount(d.React.createElement(ChatLinks, { chat: CHATS[1], chats: CHATS, onOpen: (id) => opened.push(id) }));
    const trigger = d.w.document.querySelector('button');
    assert.ok(trigger);
    await d.click(trigger);
    await d.waitFor(() => d.w.document.querySelector('[data-chat-links-graph]'));
    const graph = d.w.document.querySelector('[data-chat-links-graph]');
    assert.ok(graph, 'graph svg rendered');
    const inNode = graph.querySelector('[data-graph-node="c-in"]');
    const outNode = graph.querySelector('[data-graph-node="c-out"]');
    assert.ok(inNode, 'incoming node present');
    assert.ok(outNode, 'outgoing node present');
    assert.equal(graph.querySelector('[data-graph-node="c-alone"]'), null, 'unlinked chat not in graph');
    await d.click(outNode);
    assert.deepEqual(opened, ['c-out']);
  });
});

test('ChatLinks omits visual graph when chat has no incoming or outgoing links', async () => {
  await withDom(server, {}, async (d) => {
    const { ChatLinks } = await d.ssr('/src/v2/components/ChatLinks.tsx');
    await d.mount(d.React.createElement(ChatLinks, { chat: CHATS[3], chats: CHATS, onOpen: () => {} }));
    await d.click(d.w.document.querySelector('button'));
    await d.settle(80);
    assert.equal(d.w.document.querySelector('[data-chat-links-graph]'), null);
  });
});
