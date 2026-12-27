'use strict';
// Settings > System on a phone (live check, 24 Dec 2026): a build named by 40 characters left the words beside it no width. The layout itself is qa/v2-phone-widths.cjs.
const test = require('node:test');
const assert = require('node:assert/strict');
const { startServer, withDom } = require('./v2-dom-harness.cjs');

let server;
test.before(async () => { server = await startServer(); });
test.after(async () => { await server.close(); });

test('a commit is shown by its first nine characters, whole in the title; any other name stays as it is', async () => {
  const commit = '0123456789abcdef0123456789abcdef01234567';
  let version = commit;
  const handler = (rel) => (rel.startsWith('/version.json') ? { version } : undefined);
  await withDom(server, { hash: '#/settings/about', handler }, async (d) => {
    const { AboutPane } = await d.ssr('/src/v2/shell/MorePanes.tsx');
    const E = d.React.createElement;
    // Both rows: this page's own build and the server's.
    global.__NOEVIA_BUILD__ = commit;
    try { await d.mount(E(AboutPane, { key: 'a' })); } finally { delete global.__NOEVIA_BUILD__; }
    assert.equal(d.q('[data-about-build]').textContent, commit.slice(0, 9));
    assert.equal(d.q('[data-about-build]').getAttribute('title'), commit);
    const shown = () => d.q('[data-about-served]');
    await d.waitFor(() => shown()?.textContent !== '…', { what: 'the server\'s answer' });
    assert.equal(shown().textContent, commit.slice(0, 9));
    assert.equal(shown().getAttribute('title'), commit);
    version = 'release-38';
    await d.mount(E(AboutPane, { key: 'b' }));
    await d.waitFor(() => shown().textContent !== '…', { what: 'the second answer' });
    assert.equal(shown().textContent, 'release-38');
  });
});
