'use strict';
// A subscription sign-in row (ChatGPT, Claude, Codex) is never a saved provider in Settings: the server adds it to the list for
// a signed-in account, but there is nothing to change or remove and it is not an API provider of theirs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

const ROWS = [
  { id: 'default', label: 'This server', isDefault: true, managed: true },
  { id: 'claude-cli', kind: 'claude-cli', label: 'Claude (your subscription)', interactiveOnly: true, shared: false },
  { id: 'codex-cli', kind: 'codex-cli', label: 'ChatGPT via Codex (your subscription)', interactiveOnly: true, shared: false },
  { id: 'gemini-cli', kind: 'gemini-cli', label: 'Gemini (your subscription)', interactiveOnly: true, shared: false },
  { id: 'chatgpt-oauth', kind: 'chatgpt-oauth', label: 'ChatGPT sign-in', shared: false },
  { id: 'mine', label: 'Synthetic service', baseUrl: 'https://service.example/v1', shared: false },
];

test('subscription rows are not listed, not counted, and get no change or remove button', async () => {
  await withDom(server, { hash: '#/', handler: () => undefined }, async (d) => {
    const { countUserApiProviders } = await d.ssr('/src/v2/shell/AccountsAiPane.tsx');
    assert.equal(countUserApiProviders(ROWS), 1);
    const { ProvidersSection } = await d.ssr('/src/v2/shell/ProvidersSection.tsx');
    await d.mount(d.React.createElement(ProvidersSection, { external: { providers: ROWS, error: '', onRetry: () => {} } }));
    await d.settle(100);
    const text = d.q('body').textContent;
    assert.match(text, /Synthetic service/);
    assert.doesNotMatch(text, /your subscription|ChatGPT sign-in/);
    const labels = d.qa('button[aria-label]').map((b) => b.getAttribute('aria-label')).join(' | ');
    assert.match(labels, /Synthetic service/);
    assert.doesNotMatch(labels, /Claude|ChatGPT|Gemini/);
  });
});
